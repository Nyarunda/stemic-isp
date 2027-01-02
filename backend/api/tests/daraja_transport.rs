//! The outbound Safaricom client, tested against a local stand-in for Safaricom.
//! No real address is contacted: the stand-in listens on 127.0.0.1.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::State;
use axum::http::{header, Method, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Router;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use common::{TestApp, ORIGIN};
use http_body_util::BodyExt;
use isp_api::daraja::{CredentialSealer, HttpTransport};
use isp_api::mpesa_status::{
    BoxFuture, DarajaTransport, RegisterRequest, StatusRequest, StkRequest, TransportError,
};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

const KEY: &str = "KEY-abc123";
const SECRET: &str = "SECRET-xyz789";

#[derive(Clone)]
enum Mode {
    Ok,
    Unauthorized,
    ServerError,
    Redirect,
    Slow,
    HugeToken,
}

struct Seen {
    method: String,
    path: String,
    auth: Option<String>,
    body: String,
}

struct Mock {
    mode: Mutex<Mode>,
    seen: Mutex<Vec<Seen>>,
    tokens_issued: AtomicUsize,
}

impl Mock {
    fn set(&self, mode: Mode) {
        *self.mode.lock().unwrap() = mode;
    }
    fn count(&self, method: &str, path: &str) -> usize {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.method == method && s.path == path)
            .count()
    }
    fn total(&self) -> usize {
        self.seen.lock().unwrap().len()
    }
    fn last(&self, path: &str) -> Seen {
        let seen = self.seen.lock().unwrap();
        let s = seen.iter().rev().find(|s| s.path == path).unwrap();
        Seen {
            method: s.method.clone(),
            path: s.path.clone(),
            auth: s.auth.clone(),
            body: s.body.clone(),
        }
    }
}

async fn handle(State(mock): State<Arc<Mock>>, request: Request<Body>) -> Response {
    let method = request.method().to_string();
    let path = request.uri().path().to_string();
    let auth = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let bytes = request.into_body().collect().await.unwrap().to_bytes();
    mock.seen.lock().unwrap().push(Seen {
        method,
        path: path.clone(),
        auth,
        body: String::from_utf8_lossy(&bytes).to_string(),
    });
    let mode = mock.mode.lock().unwrap().clone();
    if path == "/oauth/v1/generate" {
        if matches!(mode, Mode::HugeToken) {
            return (StatusCode::OK, "x".repeat(200 * 1024)).into_response();
        }
        let n = mock.tokens_issued.fetch_add(1, Ordering::SeqCst) + 1;
        return axum::Json(json!({"access_token": format!("tok-{n}"), "expires_in": "3599"}))
            .into_response();
    }
    match mode {
        Mode::Unauthorized => StatusCode::UNAUTHORIZED.into_response(),
        Mode::ServerError => (StatusCode::INTERNAL_SERVER_ERROR, "boom").into_response(),
        Mode::Redirect => (StatusCode::FOUND, [(header::LOCATION, "/elsewhere")]).into_response(),
        Mode::Slow => {
            tokio::time::sleep(Duration::from_secs(3)).await;
            axum::Json(json!({"ResponseDescription": "late"})).into_response()
        }
        _ if path == "/mpesa/stkpush/v1/processrequest" => {
            axum::Json(json!({"ResponseCode":"0","CheckoutRequestID":"mock-stk-1"})).into_response()
        }
        _ => axum::Json(json!({"ResponseDescription": "ok"})).into_response(),
    }
}

async fn spawn_mock() -> (String, Arc<Mock>) {
    let mock = Arc::new(Mock {
        mode: Mutex::new(Mode::Ok),
        seen: Mutex::default(),
        tokens_issued: AtomicUsize::new(0),
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let router = Router::new().fallback(handle).with_state(mock.clone());
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    (base, mock)
}

struct FakeSealer;
impl CredentialSealer for FakeSealer {
    fn seal<'a>(
        &'a self,
        _tenant_id: Uuid,
        _environment: &'a str,
    ) -> BoxFuture<'a, Result<(String, String), TransportError>> {
        Box::pin(async { Ok(("initiator1".to_string(), "SEALED-CREDENTIAL".to_string())) })
    }
}

struct Isp {
    tenant: Uuid,
    owner: String,
}

async fn isp(app: &TestApp) -> Isp {
    let platform = app.platform_session().await;
    let (tenant, email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&email).await;
    for environment in ["sandbox", "production"] {
        let put = app
            .call(
                Method::PUT,
                &format!("/api/mpesa/credentials/{environment}"),
                Some(&owner),
                Some(json!({"consumer_key": KEY, "consumer_secret": SECRET, "passkey": "PASSKEY-q1w2"})),
            )
            .await;
        assert_eq!(put.status, StatusCode::NO_CONTENT, "{:?}", put.body);
    }
    Isp { tenant, owner }
}

fn transport(app: &TestApp, base: &str, timeout: Duration, sealed: bool) -> HttpTransport {
    HttpTransport::plain_http_for_tests(
        base,
        base,
        "https://isp.example",
        timeout,
        app.state.pool.clone(),
        app.state.config.keyring.clone(),
        sealed.then(|| Arc::new(FakeSealer) as Arc<dyn CredentialSealer>),
    )
}

fn register(isp: &Isp, environment: &str) -> RegisterRequest {
    RegisterRequest {
        tenant_id: isp.tenant,
        environment: environment.into(),
        shortcode: "123456".into(),
        confirmation_path: format!(
            "/api/public/pay-callbacks/{}/SECRETPATH/confirmation",
            isp.tenant
        ),
    }
}

fn code(result: Result<(), TransportError>) -> String {
    match result {
        Ok(()) => "ok".into(),
        Err(TransportError::NotWired) => "not_wired".into(),
        Err(TransportError::Failed(code)) => code,
    }
}

#[tokio::test]
async fn registering_sends_one_authenticated_request_and_caches_the_token() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let (base, mock) = spawn_mock().await;
    let client = transport(&app, &base, Duration::from_secs(5), false);

    assert_eq!(
        code(client.register_urls(&register(&isp, "sandbox")).await),
        "ok"
    );
    let basic = format!("Basic {}", STANDARD.encode(format!("{KEY}:{SECRET}")));
    assert_eq!(
        mock.last("/oauth/v1/generate").auth.as_deref(),
        Some(basic.as_str())
    );
    let call = mock.last("/mpesa/c2b/v1/registerurl");
    assert_eq!(call.method, "POST");
    assert_eq!(call.auth.as_deref(), Some("Bearer tok-1"));
    let body: Value = serde_json::from_str(&call.body).unwrap();
    assert_eq!(body["ShortCode"], "123456");
    assert_eq!(
        body["ConfirmationURL"],
        format!(
            "https://isp.example/api/public/pay-callbacks/{}/SECRETPATH/confirmation",
            isp.tenant
        )
    );
    assert_eq!(
        body["ValidationURL"],
        format!(
            "https://isp.example/api/public/pay-callbacks/{}/SECRETPATH/validation",
            isp.tenant
        )
    );
    assert_eq!(body["ResponseType"], "Completed");
    // The token is reused, not fetched again.
    assert_eq!(
        code(client.register_urls(&register(&isp, "sandbox")).await),
        "ok"
    );
    assert_eq!(mock.count("GET", "/oauth/v1/generate"), 1);
    assert_eq!(mock.count("POST", "/mpesa/c2b/v1/registerurl"), 2);
}

#[tokio::test]
async fn production_is_refused_before_anything_is_sent() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let (base, mock) = spawn_mock().await;
    let client = transport(&app, &base, Duration::from_secs(5), true);
    assert_eq!(
        code(client.register_urls(&register(&isp, "production")).await),
        "production_not_enabled"
    );
    assert_eq!(mock.total(), 0, "nothing may leave for production");
}

#[tokio::test]
async fn failures_are_single_attempts_with_fixed_codes_and_no_secrets() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let (base, mock) = spawn_mock().await;
    let client = transport(&app, &base, Duration::from_millis(400), false);
    let post = || mock.count("POST", "/mpesa/c2b/v1/registerurl");

    // A server error: one attempt, a fixed code.
    mock.set(Mode::ServerError);
    let result = client.register_urls(&register(&isp, "sandbox")).await;
    assert!(!format!("{result:?}").contains(SECRET));
    assert!(!format!("{result:?}").contains("tok-"));
    assert_eq!(code(result), "status_500");
    assert_eq!(post(), 1);

    // A redirect is reported, never followed.
    mock.set(Mode::Redirect);
    assert_eq!(
        code(client.register_urls(&register(&isp, "sandbox")).await),
        "status_302"
    );
    assert_eq!(mock.count("GET", "/elsewhere"), 0);
    assert_eq!(post(), 2);

    // A rejected token is forgotten, so the next call starts with a fresh one,
    // but the rejected call itself is not repeated.
    mock.set(Mode::Unauthorized);
    assert_eq!(
        code(client.register_urls(&register(&isp, "sandbox")).await),
        "status_401"
    );
    assert_eq!(post(), 3);
    mock.set(Mode::Ok);
    let issued = mock.count("GET", "/oauth/v1/generate");
    assert_eq!(
        code(client.register_urls(&register(&isp, "sandbox")).await),
        "ok"
    );
    assert_eq!(mock.count("GET", "/oauth/v1/generate"), issued + 1);

    // A slow answer times out, once.
    mock.set(Mode::Slow);
    assert_eq!(
        code(client.register_urls(&register(&isp, "sandbox")).await),
        "timeout"
    );
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(post(), 5);
}

#[tokio::test]
async fn an_oversized_answer_is_refused() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let (base, mock) = spawn_mock().await;
    let client = transport(&app, &base, Duration::from_secs(5), false);
    mock.set(Mode::HugeToken);
    assert_eq!(
        code(client.register_urls(&register(&isp, "sandbox")).await),
        "response_too_large"
    );
    assert_eq!(mock.count("POST", "/mpesa/c2b/v1/registerurl"), 0);
}

#[tokio::test]
async fn a_status_question_needs_a_sealer_and_carries_the_sealed_credential() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let rotated = app
        .call(
            Method::POST,
            "/api/mpesa/callbacks/sandbox/token",
            Some(&isp.owner),
            None,
        )
        .await;
    let path = rotated.body["confirmation_path"]
        .as_str()
        .unwrap()
        .to_string();
    let token = path.split('/').nth(5).unwrap().to_string();
    let (base, mock) = spawn_mock().await;
    let request = StatusRequest {
        tenant_id: isp.tenant,
        environment: "sandbox".into(),
        request_id: Uuid::new_v4(),
        receipt_no: "SGL1234567".into(),
        shortcode: "123456".into(),
    };

    // Without a sealer the worker stays idle and a direct send is refused.
    let unsealed = transport(&app, &base, Duration::from_secs(5), false);
    assert!(!unsealed.is_wired());
    assert_eq!(
        code(unsealed.send_status_request(&request).await),
        "initiator_credentials_not_configured"
    );
    assert_eq!(mock.total(), 0);

    let sealed = transport(&app, &base, Duration::from_secs(5), true);
    assert!(sealed.is_wired());
    assert_eq!(code(sealed.send_status_request(&request).await), "ok");
    let call = mock.last("/mpesa/transactionstatus/v1/query");
    let body: Value = serde_json::from_str(&call.body).unwrap();
    assert_eq!(body["Initiator"], "initiator1");
    assert_eq!(body["SecurityCredential"], "SEALED-CREDENTIAL");
    assert_eq!(body["TransactionID"], "SGL1234567");
    assert_eq!(
        body["ResultURL"],
        format!(
            "https://isp.example/api/public/pay-callbacks/{}/{token}/status/{}",
            isp.tenant, request.request_id
        )
    );
}

async fn call(router: &Router, method: Method, path: &str, cookie: &str) -> (StatusCode, String) {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::COOKIE, cookie)
        .header(header::ORIGIN, ORIGIN)
        .body(Body::empty())
        .unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

#[tokio::test]
async fn the_owner_registers_the_confirmation_address_and_it_is_audited_without_secrets() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let (base, mock) = spawn_mock().await;
    let mut state = app.state.clone();
    state.daraja = Arc::new(transport(&app, &base, Duration::from_secs(5), false));
    let router = isp_api::app(state);
    let register_path = "/api/mpesa/callbacks/sandbox/register";

    // Needs the paybill number and a callback address first.
    let (code, text) = call(&router, Method::POST, register_path, &isp.owner).await;
    assert_eq!(code, StatusCode::CONFLICT, "{text}");
    assert!(text.contains("paybill"));
    let settings = app
        .call(
            Method::PUT,
            "/api/mpesa/settings",
            Some(&isp.owner),
            Some(
                json!({"environment": "sandbox", "enabled": false, "paybill_shortcode": "123456"}),
            ),
        )
        .await;
    assert_eq!(settings.status, StatusCode::OK, "{:?}", settings.body);
    let (code, text) = call(&router, Method::POST, register_path, &isp.owner).await;
    assert_eq!(code, StatusCode::CONFLICT, "{text}");
    assert!(text.contains("callback address"));

    let rotated = app
        .call(
            Method::POST,
            "/api/mpesa/callbacks/sandbox/token",
            Some(&isp.owner),
            None,
        )
        .await;
    let path = rotated.body["confirmation_path"]
        .as_str()
        .unwrap()
        .to_string();
    let token = path.split('/').nth(5).unwrap().to_string();
    // A server that is not set up to call Safaricom says so.
    let (code, text) = call(&app.router, Method::POST, register_path, &isp.owner).await;
    assert_eq!(code, StatusCode::CONFLICT, "{text}");
    assert!(text.contains("not set up"));
    assert_eq!(mock.total(), 0);
    let (code, text) = call(&router, Method::POST, register_path, &isp.owner).await;
    assert_eq!(code, StatusCode::NO_CONTENT, "{text}");
    let sent: Value = serde_json::from_str(&mock.last("/mpesa/c2b/v1/registerurl").body).unwrap();
    assert_eq!(
        sent["ConfirmationURL"],
        format!("https://isp.example{path}")
    );

    // Production is refused by the client even with everything in place, and
    // nothing leaves.
    let made = app
        .call(
            Method::POST,
            "/api/mpesa/callbacks/production/token",
            Some(&isp.owner),
            None,
        )
        .await;
    assert_eq!(made.status, StatusCode::OK, "{:?}", made.body);
    let production_token = made.body["confirmation_path"]
        .as_str()
        .unwrap()
        .split('/')
        .nth(5)
        .unwrap()
        .to_string();
    let before = mock.total();
    let (code, text) = call(
        &router,
        Method::POST,
        "/api/mpesa/callbacks/production/register",
        &isp.owner,
    )
    .await;
    assert_eq!(code, StatusCode::CONFLICT, "{text}");
    assert!(!text.contains(&token) && !text.contains(&production_token));
    assert!(text.contains("production_not_enabled"), "{text}");
    assert_eq!(mock.total(), before);

    // The trail names the environment and a result code, never an address or token.
    let mut tx = isp_api::db::begin_scoped(
        &app.app_pool,
        &isp_api::db::Scope {
            tenant_id: Some(isp.tenant),
            system_worker: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT outcome, details::text FROM isp.audit_log \
          WHERE tenant_id = $1 AND action = 'mpesa.callback.registered' ORDER BY occurred_at",
    )
    .bind(isp.tenant)
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    tx.rollback().await.unwrap();
    assert!(rows.iter().any(|(outcome, _)| outcome == "success"));
    assert!(rows
        .iter()
        .any(|(_, d)| d.contains("production_not_enabled")));
    for (_, details) in &rows {
        assert!(!details.contains(&token) && !details.contains(&production_token));
        assert!(!details.contains("isp.example"));
    }
}

#[tokio::test]
async fn stk_transport_sandbox_only_and_single_attempt_on_failure() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let rotated = app
        .call(
            Method::POST,
            "/api/mpesa/callbacks/sandbox/token",
            Some(&isp.owner),
            None,
        )
        .await;
    assert_eq!(rotated.status, StatusCode::OK);
    let (base, mock) = spawn_mock().await;
    let client = transport(&app, &base, Duration::from_secs(5), false);
    let mut request = StkRequest {
        tenant_id: isp.tenant,
        environment: "production".into(),
        request_id: Uuid::new_v4(),
        shortcode: "123456".into(),
        buy_goods: false,
        phone: "254712345678".into(),
        amount_minor: 10000,
    };
    assert!(matches!(
        client.send_stk_push(&request).await,
        Err(TransportError::Failed(code)) if code == "production_not_enabled"
    ));
    assert_eq!(mock.total(), 0);
    request.environment = "sandbox".into();
    let accepted = client.send_stk_push(&request).await.unwrap();
    assert_eq!(accepted.checkout_request_id, "mock-stk-1");
    let path = "/mpesa/stkpush/v1/processrequest";
    let call = mock.last(path);
    let body: Value = serde_json::from_str(&call.body).unwrap();
    assert_eq!(body["Amount"], 100);
    assert_eq!(body["PhoneNumber"], request.phone);
    assert_eq!(body["TransactionType"], "CustomerPayBillOnline");
    assert_eq!(body["PartyB"], "123456");
    assert_eq!(
        body["AccountReference"],
        &request.request_id.simple().to_string()[..12]
    );
    assert_eq!(mock.count("POST", path), 1);
    // A till is paid with the Buy Goods transaction type.
    request.buy_goods = true;
    request.request_id = Uuid::new_v4();
    client.send_stk_push(&request).await.unwrap();
    let till_body: Value = serde_json::from_str(&mock.last(path).body).unwrap();
    assert_eq!(till_body["TransactionType"], "CustomerBuyGoodsOnline");
    assert_eq!(till_body["PartyB"], "123456");
    assert_eq!(mock.count("POST", path), 2);
    mock.set(Mode::ServerError);
    assert!(matches!(
        client.send_stk_push(&request).await,
        Err(TransportError::Failed(code)) if code == "stk_http_failure"
    ));
    assert_eq!(mock.count("POST", path), 3);
}
