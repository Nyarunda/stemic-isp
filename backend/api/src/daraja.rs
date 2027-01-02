//! The outbound HTTPS client for Safaricom's Daraja API (Phase 6C, part B3).
//!
//! Rules this module keeps, each of them tested:
//!   * TLS certificates are always verified; plain HTTP exists only in a
//!     constructor named for tests and never in a configured deployment.
//!   * Explicit connect and request timeouts, a small bounded connection pool,
//!     redirects are never followed, and a response is read only up to a cap.
//!   * One attempt per call. Nothing is retried automatically: the callers
//!     decide, and a repeated money-moving call needs an idempotency guarantee
//!     that Safaricom's contract has not been shown to give.
//!   * Credentials and access tokens are never logged, put in an error, or
//!     returned. Errors are short fixed codes.
//!   * Sandbox and production are separate: each has its own base address from
//!     its own setting, its own stored credentials, and production is refused
//!     while [`PRODUCTION_CONTRACT_VERIFIED`] is false.
//!
//! Safaricom-specific paths and bodies are in [`contract`] and are UNVERIFIED
//! against the official text.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use isp_secrets::Keyring;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::db::{begin_scoped, Scope};
use crate::mpesa_status::{
    contract as status_contract, BoxFuture, DarajaTransport, RegisterRequest, StatusRequest,
    StkAccepted, StkRequest, TransportError,
};
use crate::routes::mpesa::secret_name;
use crate::secrets_store;

/// Production calls stay refused until the official contracts and Safaricom's
/// callback addresses have been verified by the owner and this is changed in a
/// reviewed commit. It is deliberately a constant, not a setting.
pub const PRODUCTION_CONTRACT_VERIFIED: bool = false;

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
/// The most of a response that is ever read. Real answers are far smaller.
pub const MAX_RESPONSE_BYTES: usize = 64 * 1024;
const POOL_IDLE_PER_HOST: usize = 2;
const POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

/// Safaricom's paths and bodies (UNVERIFIED: owner to check).
pub mod contract {
    use super::*;

    pub const OAUTH_PATH: &str = "/oauth/v1/generate?grant_type=client_credentials";
    pub const REGISTER_PATH: &str = "/mpesa/c2b/v1/registerurl";
    pub const STK_PATH: &str = "/mpesa/stkpush/v1/processrequest";
    pub const STATUS_PATH: &str = "/mpesa/transactionstatus/v1/query";

    /// UNVERIFIED response format. An accepted prompt is not a payment.
    pub fn parse_stk_accepted(bytes: &[u8]) -> Result<StkAccepted, TransportError> {
        let value: Value = serde_json::from_slice(bytes).map_err(|_| failed("stk_unreadable"))?;
        if value["ResponseCode"].as_str() != Some("0") {
            return Err(failed("stk_not_accepted"));
        }
        let id = value["CheckoutRequestID"]
            .as_str()
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 128
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            })
            .ok_or_else(|| failed("stk_unreadable"))?;
        Ok(StkAccepted {
            checkout_request_id: id.to_owned(),
        })
    }

    /// Safaricom's register call takes both addresses. The validation address
    /// only ever answers "accepted" and stores nothing (a payment is stored only
    /// by the confirmation, after it is complete), and `ResponseType` is
    /// `Completed`, so a payment is never held back waiting for it.
    pub fn register_body(shortcode: &str, confirmation_url: &str, validation_url: &str) -> Value {
        json!({
            "ShortCode": shortcode,
            "ResponseType": "Completed",
            "ConfirmationURL": confirmation_url,
            "ValidationURL": validation_url,
        })
    }
}

/// Where the sealed security credential for a status question comes from.
/// Safaricom wants the initiator's password encrypted with its own public
/// certificate; that needs the certificate, the initiator's stored login and a
/// crypto dependency, none of which exist yet. Until a sealer is supplied,
/// status questions are not sent.
pub trait CredentialSealer: Send + Sync {
    /// Returns the initiator name and the sealed security credential.
    fn seal<'a>(
        &'a self,
        tenant_id: Uuid,
        environment: &'a str,
    ) -> BoxFuture<'a, Result<(String, String), TransportError>>;
}

#[derive(Clone)]
pub struct DarajaConfig {
    sandbox_base: Option<String>,
    production_base: Option<String>,
    public_base: String,
}

fn clean_https_base(raw: &str) -> Result<String, String> {
    let url = reqwest::Url::parse(raw.trim()).map_err(|_| "not a valid address".to_string())?;
    if url.scheme() != "https" {
        return Err("must start with https://".into());
    }
    if url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !(url.path() == "/" || url.path().is_empty())
    {
        return Err("must be a bare https address with no login, path or query".into());
    }
    Ok(url.as_str().trim_end_matches('/').to_string())
}

impl DarajaConfig {
    pub fn new(
        sandbox_base: Option<&str>,
        production_base: Option<&str>,
        public_base: &str,
    ) -> Result<Self, String> {
        let check = |label: &str, value: Option<&str>| {
            value
                .map(|v| clean_https_base(v).map_err(|e| format!("{label}: {e}")))
                .transpose()
        };
        Ok(Self {
            sandbox_base: check("DARAJA_SANDBOX_BASE_URL", sandbox_base)?,
            production_base: check("DARAJA_PRODUCTION_BASE_URL", production_base)?,
            public_base: clean_https_base(public_base)
                .map_err(|e| format!("PUBLIC_BASE_URL: {e}"))?,
        })
    }

    /// Reads `PUBLIC_BASE_URL`, `DARAJA_SANDBOX_BASE_URL` and
    /// `DARAJA_PRODUCTION_BASE_URL`. Nothing is built in: with no public
    /// address, or no Safaricom address at all, there is no client.
    pub fn from_env() -> Result<Option<Self>, String> {
        let get = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
        let (Some(public), sandbox, production) = (
            get("PUBLIC_BASE_URL"),
            get("DARAJA_SANDBOX_BASE_URL"),
            get("DARAJA_PRODUCTION_BASE_URL"),
        ) else {
            return Ok(None);
        };
        if sandbox.is_none() && production.is_none() {
            return Ok(None);
        }
        Self::new(sandbox.as_deref(), production.as_deref(), &public).map(Some)
    }
}

struct Credentials {
    consumer_key: String,
    consumer_secret: String,
}

#[derive(Deserialize)]
struct StoredCredentials {
    consumer_key: String,
    consumer_secret: String,
    #[serde(default)]
    passkey: String,
}

struct CachedToken {
    token: String,
    good_until: Instant,
}

pub struct HttpTransport {
    client: reqwest::Client,
    config: DarajaConfig,
    pool: PgPool,
    keyring: Arc<Keyring>,
    tokens: Mutex<HashMap<(Uuid, String), CachedToken>>,
    sealer: Option<Arc<dyn CredentialSealer>>,
}

fn builder(connect: Duration, request: Duration) -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .use_rustls_tls()
        .connect_timeout(connect)
        .timeout(request)
        .pool_max_idle_per_host(POOL_IDLE_PER_HOST)
        .pool_idle_timeout(POOL_IDLE_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        // A proxy set in the environment would silently carry the ISP's
        // payment traffic; this client talks to Safaricom directly.
        .no_proxy()
        .user_agent("stemic-isp")
}

fn failed(code: &str) -> TransportError {
    TransportError::Failed(code.to_string())
}

impl HttpTransport {
    pub fn new(
        config: DarajaConfig,
        pool: PgPool,
        keyring: Arc<Keyring>,
        sealer: Option<Arc<dyn CredentialSealer>>,
    ) -> Result<Self, String> {
        let client = builder(CONNECT_TIMEOUT, REQUEST_TIMEOUT)
            .https_only(true)
            .build()
            .map_err(|_| "could not build the HTTPS client".to_string())?;
        Ok(Self {
            client,
            config,
            pool,
            keyring,
            tokens: Mutex::new(HashMap::new()),
            sealer,
        })
    }

    /// FOR TESTS ONLY: talks plain HTTP to a local stand-in for Safaricom, with
    /// short timeouts. Never used by the application.
    pub fn plain_http_for_tests(
        sandbox_base: &str,
        production_base: &str,
        public_base: &str,
        request_timeout: Duration,
        pool: PgPool,
        keyring: Arc<Keyring>,
        sealer: Option<Arc<dyn CredentialSealer>>,
    ) -> Self {
        let client = builder(Duration::from_secs(2), request_timeout)
            .build()
            .expect("test client");
        Self {
            client,
            config: DarajaConfig {
                sandbox_base: Some(sandbox_base.trim_end_matches('/').to_string()),
                production_base: Some(production_base.trim_end_matches('/').to_string()),
                public_base: public_base.trim_end_matches('/').to_string(),
            },
            pool,
            keyring,
            tokens: Mutex::new(HashMap::new()),
            sealer,
        }
    }

    fn base_for(&self, environment: &str) -> Result<&str, TransportError> {
        let base = match environment {
            "sandbox" => self.config.sandbox_base.as_deref(),
            "production" => {
                if !PRODUCTION_CONTRACT_VERIFIED {
                    return Err(failed("production_not_enabled"));
                }
                self.config.production_base.as_deref()
            }
            _ => return Err(failed("unknown_environment")),
        };
        base.ok_or_else(|| failed("not_configured"))
    }

    async fn credentials(
        &self,
        tenant_id: Uuid,
        environment: &str,
    ) -> Result<Credentials, TransportError> {
        let scope = Scope {
            tenant_id: Some(tenant_id),
            system_worker: true,
            ..Scope::default()
        };
        let mut tx = begin_scoped(&self.pool, &scope)
            .await
            .map_err(|_| failed("database"))?;
        let raw = secrets_store::get(&mut tx, &self.keyring, tenant_id, &secret_name(environment))
            .await
            .map_err(|_| failed("database"))?;
        tx.rollback().await.map_err(|_| failed("database"))?;
        let stored: StoredCredentials = raw
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .ok_or_else(|| failed("no_credentials"))?;
        Ok(Credentials {
            consumer_key: stored.consumer_key,
            consumer_secret: stored.consumer_secret,
        })
    }

    /// Reads at most [`MAX_RESPONSE_BYTES`] of the answer.
    async fn read_capped(mut response: reqwest::Response) -> Result<Vec<u8>, TransportError> {
        if response
            .content_length()
            .is_some_and(|n| n > MAX_RESPONSE_BYTES as u64)
        {
            return Err(failed("response_too_large"));
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(map_error)? {
            if body.len() + chunk.len() > MAX_RESPONSE_BYTES {
                return Err(failed("response_too_large"));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }

    async fn access_token(
        &self,
        tenant_id: Uuid,
        environment: &str,
    ) -> Result<String, TransportError> {
        let key = (tenant_id, environment.to_string());
        if let Some(cached) = self.tokens.lock().ok().and_then(|t| {
            t.get(&key)
                .filter(|c| c.good_until > Instant::now())
                .map(|c| c.token.clone())
        }) {
            return Ok(cached);
        }
        let base = self.base_for(environment)?;
        let credentials = self.credentials(tenant_id, environment).await?;
        let response = self
            .client
            .get(format!("{base}{}", contract::OAUTH_PATH))
            .basic_auth(
                &credentials.consumer_key,
                Some(&credentials.consumer_secret),
            )
            .send()
            .await
            .map_err(map_error)?;
        let status = response.status();
        let body = Self::read_capped(response).await?;
        if !status.is_success() {
            return Err(failed(&format!("oauth_status_{}", status.as_u16())));
        }
        let value: Value = serde_json::from_slice(&body).map_err(|_| failed("oauth_unreadable"))?;
        let token = value["access_token"]
            .as_str()
            .filter(|t| !t.is_empty() && t.len() <= 512)
            .ok_or_else(|| failed("oauth_unreadable"))?
            .to_string();
        let lifetime = match &value["expires_in"] {
            Value::String(s) => s.trim().parse::<u64>().ok(),
            Value::Number(n) => n.as_u64(),
            _ => None,
        }
        .unwrap_or(0)
        .clamp(0, 3600);
        // Renew a minute early; a token with no usable lifetime is not cached.
        if lifetime > 60 {
            if let Ok(mut tokens) = self.tokens.lock() {
                tokens.insert(
                    key,
                    CachedToken {
                        token: token.clone(),
                        good_until: Instant::now() + Duration::from_secs(lifetime - 60),
                    },
                );
            }
        }
        Ok(token)
    }

    fn forget_token(&self, tenant_id: Uuid, environment: &str) {
        if let Ok(mut tokens) = self.tokens.lock() {
            tokens.remove(&(tenant_id, environment.to_string()));
        }
    }

    /// One attempt, no retry. A 401 forgets the cached token so the next call
    /// starts fresh, but this call still fails.
    async fn post(
        &self,
        tenant_id: Uuid,
        environment: &str,
        path: &str,
        body: &Value,
    ) -> Result<(), TransportError> {
        let token = self.access_token(tenant_id, environment).await?;
        let base = self.base_for(environment)?;
        let response = self
            .client
            .post(format!("{base}{path}"))
            .bearer_auth(&token)
            .json(body)
            .send()
            .await
            .map_err(map_error)?;
        let status = response.status();
        // Drain (bounded) so the connection can be reused; the body is not kept.
        let _ = Self::read_capped(response).await;
        if status.as_u16() == 401 {
            self.forget_token(tenant_id, environment);
        }
        if status.is_success() {
            Ok(())
        } else {
            Err(failed(&format!("status_{}", status.as_u16())))
        }
    }
}

fn map_error(error: reqwest::Error) -> TransportError {
    // Never include the error text: it can carry the address and, for a
    // redirect, a location. Only a fixed code leaves this module.
    let code = if error.is_timeout() {
        "timeout"
    } else if error.is_connect() {
        "connect"
    } else if error.is_redirect() {
        "redirect"
    } else if error.is_request() {
        "request"
    } else {
        "transport"
    };
    TransportError::Failed(code.to_string())
}

impl DarajaTransport for HttpTransport {
    fn is_wired(&self) -> bool {
        self.sealer.is_some()
    }

    fn send_status_request<'a>(
        &'a self,
        request: &'a StatusRequest,
    ) -> BoxFuture<'a, Result<(), TransportError>> {
        Box::pin(async move {
            let sealer = self
                .sealer
                .as_ref()
                .ok_or_else(|| failed("initiator_credentials_not_configured"))?;
            self.base_for(&request.environment)?;
            let (initiator, security_credential) =
                sealer.seal(request.tenant_id, &request.environment).await?;
            let result_url = format!(
                "{}/api/public/pay-callbacks/{}/{{token}}/status/{}",
                self.config.public_base, request.tenant_id, request.request_id
            );
            // The token is filled in from the stored secret, never passed around.
            let result_url = self
                .fill_token(request.tenant_id, &request.environment, result_url)
                .await?;
            let mut body = status_contract::status_request_body(request, &result_url);
            body["Initiator"] = Value::String(initiator);
            body["SecurityCredential"] = Value::String(security_credential);
            self.post(
                request.tenant_id,
                &request.environment,
                contract::STATUS_PATH,
                &body,
            )
            .await
        })
    }

    fn send_stk_push<'a>(
        &'a self,
        request: &'a StkRequest,
    ) -> BoxFuture<'a, Result<StkAccepted, TransportError>> {
        Box::pin(async move {
            use base64::Engine as _;
            // STK remains sandbox-only even if other contracts are enabled.
            if request.environment != "sandbox" {
                return Err(failed("production_not_enabled"));
            }
            let base = self.base_for("sandbox")?;
            if request.amount_minor <= 0
                || request.amount_minor % 100 != 0
                || request.phone.len() != 12
                || !request.phone.starts_with("254")
                || !request.phone.bytes().all(|b| b.is_ascii_digit())
                || !(5..=7).contains(&request.shortcode.len())
                || !request.shortcode.bytes().all(|b| b.is_ascii_digit())
            {
                return Err(failed("invalid_stk_request"));
            }
            let mut tx = begin_scoped(
                &self.pool,
                &Scope {
                    tenant_id: Some(request.tenant_id),
                    system_worker: true,
                    ..Scope::default()
                },
            )
            .await
            .map_err(|_| failed("database"))?;
            let raw = secrets_store::get(
                &mut tx,
                &self.keyring,
                request.tenant_id,
                &secret_name("sandbox"),
            )
            .await
            .map_err(|_| failed("database"))?;
            tx.rollback().await.map_err(|_| failed("database"))?;
            let stored: StoredCredentials = raw
                .and_then(|b| serde_json::from_slice(&b).ok())
                .ok_or_else(|| failed("no_credentials"))?;
            if stored.passkey.is_empty() {
                return Err(failed("no_passkey"));
            }
            let now = time::OffsetDateTime::now_utc()
                .to_offset(time::UtcOffset::from_hms(3, 0, 0).map_err(|_| failed("clock"))?);
            let timestamp = format!(
                "{:04}{:02}{:02}{:02}{:02}{:02}",
                now.year(),
                u8::from(now.month()),
                now.day(),
                now.hour(),
                now.minute(),
                now.second()
            );
            let password = base64::engine::general_purpose::STANDARD.encode(format!(
                "{}{}{}",
                request.shortcode, stored.passkey, timestamp
            ));
            let callback = self
                .fill_token(
                    request.tenant_id,
                    "sandbox",
                    format!(
                        "{}/api/public/pay-callbacks/{}/{{token}}/stk/{}",
                        self.config.public_base, request.tenant_id, request.request_id
                    ),
                )
                .await?;
            // UNVERIFIED Daraja STK wire contract; no receipt authority.
            let body = json!({
                "BusinessShortCode": request.shortcode,
                "Password": password,
                "Timestamp": timestamp,
                "TransactionType": if request.buy_goods {
                    "CustomerBuyGoodsOnline"
                } else {
                    "CustomerPayBillOnline"
                },
                "Amount": request.amount_minor / 100,
                "PartyA": request.phone,
                "PartyB": request.shortcode,
                "PhoneNumber": request.phone,
                "CallBackURL": callback,
                "AccountReference": &request.request_id.simple().to_string()[..12],
                "TransactionDesc": "Internet payment"
            });
            let token = self.access_token(request.tenant_id, "sandbox").await?;
            let response = self
                .client
                .post(format!("{base}{}", contract::STK_PATH))
                .bearer_auth(token)
                .json(&body)
                .send()
                .await
                .map_err(map_error)?;
            let status = response.status();
            let bytes = Self::read_capped(response).await?;
            if status.as_u16() == 401 {
                self.forget_token(request.tenant_id, "sandbox");
            }
            if !status.is_success() {
                return Err(failed("stk_http_failure"));
            }
            contract::parse_stk_accepted(&bytes)
        })
    }

    fn register_urls<'a>(
        &'a self,
        request: &'a RegisterRequest,
    ) -> BoxFuture<'a, Result<(), TransportError>> {
        Box::pin(async move {
            let url = format!("{}{}", self.config.public_base, request.confirmation_path);
            let validation = url.trim_end_matches("/confirmation").to_string() + "/validation";
            let body = contract::register_body(&request.shortcode, &url, &validation);
            self.post(
                request.tenant_id,
                &request.environment,
                contract::REGISTER_PATH,
                &body,
            )
            .await
        })
    }
}

impl HttpTransport {
    /// Puts the environment's callback token into an address template.
    async fn fill_token(
        &self,
        tenant_id: Uuid,
        environment: &str,
        template: String,
    ) -> Result<String, TransportError> {
        let scope = Scope {
            tenant_id: Some(tenant_id),
            system_worker: true,
            ..Scope::default()
        };
        let mut tx = begin_scoped(&self.pool, &scope)
            .await
            .map_err(|_| failed("database"))?;
        let token = secrets_store::get(
            &mut tx,
            &self.keyring,
            tenant_id,
            &crate::mpesa_c2b::callback_secret_name(environment),
        )
        .await
        .map_err(|_| failed("database"))?;
        tx.rollback().await.map_err(|_| failed("database"))?;
        let token = token
            .and_then(|b| String::from_utf8(b).ok())
            .filter(|t| crate::mpesa_c2b::token_shaped(t))
            .ok_or_else(|| failed("no_callback_token"))?;
        Ok(template.replace("{token}", &token))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn only_bare_https_addresses_are_accepted() {
        let ok = DarajaConfig::new(
            Some("https://sandbox.example"),
            None,
            "https://isp.example/",
        );
        assert!(ok.is_ok());
        for bad in [
            "http://sandbox.example",
            "https://user:pw@sandbox.example",
            "https://sandbox.example/path",
            "https://sandbox.example/?q=1",
            "ftp://x",
            "nonsense",
        ] {
            assert!(
                DarajaConfig::new(Some(bad), None, "https://isp.example").is_err(),
                "{bad}"
            );
        }
        assert!(DarajaConfig::new(None, None, "http://isp.example").is_err());
    }

    /// The guarantees in the module comment, guarded against a careless edit.
    #[test]
    fn the_client_never_turns_off_verification_or_retries() {
        let source = include_str!("daraja.rs");
        let code = source.split("#[cfg(test)]").next().unwrap();
        for forbidden in [
            "danger_accept",
            "add_root_certificate",
            "redirect::Policy::limited",
            "redirect::Policy::default",
            "tracing::",
            "println!",
            "eprintln!",
            "dbg!",
        ] {
            assert!(!code.contains(forbidden), "{forbidden} must not appear");
        }
        // Mentions of "retry" belong in prose only.
        for line in code.lines().filter(|l| !l.trim_start().starts_with("//")) {
            assert!(!line.contains("retry"), "{line}");
        }
    }
}
