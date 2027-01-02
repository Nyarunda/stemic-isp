//! Shared helpers for database-backed integration tests.
//!
//! Tests run only when `TEST_DATABASE_URL` (runtime role `isp_app`) and
//! `TEST_MIGRATION_URL` (role `isp_migrator`) are set, against a migrated
//! database. Each test creates its own ISPs and users with unique names, so
//! tests can run in parallel against one database.
#![allow(dead_code, clippy::unwrap_used)]

use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::Router;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use http_body_util::BodyExt;
use isp_api::auth::password::hash_blocking;
use isp_api::auth::totp;
use isp_api::client_ip::TrustedProxies;
use isp_api::config::Config;
use isp_api::state::AppState;
use isp_secrets::Keyring;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use std::sync::Arc;
use time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

pub const ORIGIN: &str = "https://app.test";
/// What the test server expects FreeRADIUS to present.
pub const RADIUS_TOKEN: &str = "test-radius-token-0123456789abcdef-xyz";
pub const PASSWORD: &str = "correct horse battery staple";

pub fn test_keyring(active: u32) -> Keyring {
    let spec = format!(
        "1:{},2:{}",
        STANDARD.encode([11_u8; 32]),
        STANDARD.encode([22_u8; 32])
    );
    Keyring::parse(&spec, &active.to_string()).unwrap()
}

pub struct TestApp {
    pub router: Router,
    pub state: AppState,
    pub app_pool: PgPool,
    pub migrator_pool: PgPool,
}

pub async fn setup() -> Option<TestApp> {
    setup_with_proxies(TrustedProxies::default()).await
}

/// Like `setup`, with the given trusted reverse proxies.
pub async fn setup_with_proxies(trusted_proxies: TrustedProxies) -> Option<TestApp> {
    setup_full(trusted_proxies, isp_api::sms::SmsConfig::default(), None).await
}

/// Like `setup`, with the given SMS settings.
pub async fn setup_with_sms(sms: isp_api::sms::SmsConfig) -> Option<TestApp> {
    setup_full(TrustedProxies::default(), sms, None).await
}

/// Like `setup_with_sms`, with a platform SMS provider login configured.
pub async fn setup_with_platform_sms(
    sms: isp_api::sms::SmsConfig,
    platform: isp_api::sms::ProviderCredentials,
) -> Option<TestApp> {
    setup_full(TrustedProxies::default(), sms, Some(platform)).await
}

async fn setup_full(
    trusted_proxies: TrustedProxies,
    sms: isp_api::sms::SmsConfig,
    sms_platform: Option<isp_api::sms::ProviderCredentials>,
) -> Option<TestApp> {
    let (Ok(app_url), Ok(migration_url)) = (
        std::env::var("TEST_DATABASE_URL"),
        std::env::var("TEST_MIGRATION_URL"),
    ) else {
        eprintln!("skipping: TEST_DATABASE_URL / TEST_MIGRATION_URL not set");
        return None;
    };
    let app_pool = PgPoolOptions::new()
        .max_connections(8)
        .connect(&app_url)
        .await
        .unwrap();
    let migrator_pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&migration_url)
        .await
        .unwrap();
    let config = Config {
        database_url: app_url,
        bind: "127.0.0.1:0".into(),
        app_origin: ORIGIN.into(),
        cookie_secure: false,
        session_idle: Duration::minutes(30),
        session_absolute: Duration::hours(12),
        max_failed_logins: 5,
        lockout_minutes: 15,
        password_hash_concurrency: 4,
        trusted_proxies: Arc::new(trusted_proxies),
        keyring: Arc::new(test_keyring(1)),
        invitation_ttl_hours: 24,
        invitation_manual_delivery: true,
        invitation_mail_from: None,
        invitation_sendmail_path: "/usr/sbin/sendmail".into(),
        sms,
        sms_platform,
        portal_mock_payments: true,
        router_writes_enabled: false,
        radius_token_sha256: Some(<[u8; 32]>::from(Sha256::digest(RADIUS_TOKEN.as_bytes()))),
        radius_source_check: isp_api::routes::radius::SourceCheck::Off,
        plan_router_check: isp_api::routes::radius::SourceCheck::Off,
        backup_status_file: None,
        hosts: Default::default(),
    };
    let state = AppState::new(app_pool.clone(), config);
    Some(TestApp {
        router: isp_api::app(state.clone()),
        state,
        app_pool,
        migrator_pool,
    })
}

pub fn unique(prefix: &str) -> String {
    format!("{prefix}-{}", &Uuid::new_v4().simple().to_string()[..10])
}

pub struct Reply {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Value,
}

impl Reply {
    pub fn cookie(&self) -> Option<String> {
        self.headers
            .get(header::SET_COOKIE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(';').next())
            .map(str::to_string)
    }

    pub fn error(&self) -> &str {
        self.body["error"].as_str().unwrap_or("")
    }
}

impl TestApp {
    pub async fn call(
        &self,
        method: Method,
        path: &str,
        cookie: Option<&str>,
        body: Option<Value>,
    ) -> Reply {
        self.call_with_origin(method, path, cookie, body, Some(ORIGIN))
            .await
    }

    pub async fn call_with_origin(
        &self,
        method: Method,
        path: &str,
        cookie: Option<&str>,
        body: Option<Value>,
        origin: Option<&str>,
    ) -> Reply {
        let mut request = Request::builder().method(method).uri(path);
        if let Some(cookie) = cookie {
            request = request.header(header::COOKIE, cookie);
        }
        if let Some(origin) = origin {
            request = request.header(header::ORIGIN, origin);
        }
        let request = match body {
            Some(body) => request
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
            None => request.body(Body::empty()).unwrap(),
        };
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or(Value::Null)
        };
        Reply {
            status,
            headers,
            body,
        }
    }

    /// A sign-in attempt arriving over TCP from `peer`, optionally carrying an
    /// `X-Forwarded-For` header. Returns only the status.
    pub async fn login_from(
        &self,
        peer: std::net::SocketAddr,
        forwarded_for: Option<&str>,
        email: &str,
    ) -> StatusCode {
        let mut request = Request::builder()
            .method(Method::POST)
            .uri("/api/auth/login")
            .header(header::ORIGIN, ORIGIN)
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(value) = forwarded_for {
            request = request.header("x-forwarded-for", value);
        }
        let mut request = request
            .body(Body::from(
                json!({ "email": email, "password": "x" }).to_string(),
            ))
            .unwrap();
        request
            .extensions_mut()
            .insert(axum::extract::ConnectInfo(peer));
        self.router.clone().oneshot(request).await.unwrap().status()
    }

    pub async fn get(&self, path: &str, cookie: &str) -> Reply {
        self.call(Method::GET, path, Some(cookie), None).await
    }

    pub async fn post(&self, path: &str, cookie: Option<&str>, body: Value) -> Reply {
        self.call(Method::POST, path, cookie, Some(body)).await
    }

    pub async fn login(&self, email: &str, password: &str) -> Reply {
        self.post(
            "/api/auth/login",
            None,
            json!({ "email": email, "password": password }),
        )
        .await
    }

    /// Creates a platform staff account directly (as `isp-migrate` does).
    pub async fn create_platform_admin(&self) -> String {
        let email = format!("{}@stemic.test", unique("admin"));
        let hash = hash_blocking(PASSWORD).unwrap();
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO isp.users (id, email, display_name, password_hash, is_platform_staff) VALUES ($1, $2, 'Platform Admin', $3, true)",
        )
        .bind(id)
        .bind(&email)
        .bind(&hash)
        .execute(&self.migrator_pool)
        .await
        .unwrap();
        // As isp-migrate does: the first administrator holds every permission.
        sqlx::query(
            "INSERT INTO isp.platform_staff_permissions (user_id, permission_key) \
             SELECT $1, key FROM isp.platform_permissions",
        )
        .bind(id)
        .execute(&self.migrator_pool)
        .await
        .unwrap();
        email
    }

    /// Signs in and completes MFA (setting it up if needed). Returns the
    /// session cookie and the TOTP secret.
    pub async fn login_with_mfa(&self, email: &str, secret: Option<&[u8]>) -> (String, Vec<u8>) {
        let login = self.login(email, PASSWORD).await;
        assert_eq!(
            login.status,
            StatusCode::OK,
            "login failed: {:?}",
            login.body
        );
        let cookie = login.cookie().unwrap();
        let secret = match secret {
            Some(secret) => {
                let code = totp::code_for(secret, isp_api::auth::unix_now()).unwrap();
                let verified = self
                    .post(
                        "/api/auth/mfa/verify",
                        Some(&cookie),
                        json!({ "code": code }),
                    )
                    .await;
                assert_eq!(verified.status, StatusCode::OK, "{:?}", verified.body);
                secret.to_vec()
            }
            None => {
                let setup = self
                    .post("/api/auth/mfa/setup", Some(&cookie), json!({}))
                    .await;
                assert_eq!(setup.status, StatusCode::OK, "{:?}", setup.body);
                let secret = base32_decode(setup.body["secret"].as_str().unwrap());
                let code = totp::code_for(&secret, isp_api::auth::unix_now()).unwrap();
                let enabled = self
                    .post(
                        "/api/auth/mfa/enable",
                        Some(&cookie),
                        json!({ "code": code }),
                    )
                    .await;
                assert_eq!(enabled.status, StatusCode::OK, "{:?}", enabled.body);
                secret
            }
        };
        (cookie, secret)
    }

    /// A platform admin session with MFA done.
    pub async fn platform_session(&self) -> String {
        let email = self.create_platform_admin().await;
        self.login_with_mfa(&email, None).await.0
    }

    /// Creates an ISP with an owner; returns (tenant id, owner email).
    pub async fn create_isp(&self, platform_cookie: &str) -> (Uuid, String) {
        let slug = unique("isp");
        let owner_email = format!("{}@isp.test", unique("owner"));
        let reply = self
            .post(
                "/api/platform/tenant-invitations",
                Some(platform_cookie),
                json!({
                    "slug": slug, "display_name": format!("ISP {slug}"),
                    "owner_email": owner_email, "owner_name": "Owner"
                }),
            )
            .await;
        assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
        self.register_invitation(reply.body["token"].as_str().unwrap())
            .await;
        (
            reply.body["invitation"]["tenant_id"]
                .as_str()
                .unwrap()
                .parse()
                .unwrap(),
            owner_email,
        )
    }

    pub async fn register_invitation(&self, token: &str) {
        let reply = self
            .post(
                "/api/invitations/register",
                None,
                json!({"token": token, "password": PASSWORD}),
            )
            .await;
        assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    }

    pub async fn invite_member(&self, cookie: &str, email: &str, role: &str) {
        let reply = self
            .post(
                "/api/invitations",
                Some(cookie),
                json!({"email": email, "display_name": role, "role": role}),
            )
            .await;
        assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
        self.register_invitation(reply.body["token"].as_str().unwrap())
            .await;
    }

    /// An owner session (single ISP, so it is selected automatically) with MFA done.
    pub async fn owner_session(&self, owner_email: &str) -> String {
        self.login_with_mfa(owner_email, None).await.0
    }
}

pub fn base32_decode(input: &str) -> Vec<u8> {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut out = Vec::new();
    let mut buffer: u32 = 0;
    let mut bits = 0;
    for c in input.bytes() {
        let value = ALPHABET.iter().position(|&a| a == c).unwrap() as u32;
        buffer = (buffer << 5) | value;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(((buffer >> bits) & 0xff) as u8);
        }
    }
    out
}
