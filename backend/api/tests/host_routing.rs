//! Separate addresses: platform admin, platform support, and each ISP. Each kind of person signs in
//! on their own address only, a page on one address cannot act for another, and platform staff
//! hand out and take back ISP addresses.
#![allow(clippy::unwrap_used)]
mod common;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use common::{unique, TestApp, PASSWORD};
use http_body_util::BodyExt;
use isp_api::host::HostPlan;
use isp_api::state::AppState;
use serde_json::{json, Value};
use tower::ServiceExt;

fn strict(app: &TestApp) -> axum::Router {
    let mut config = (*app.state.config).clone();
    config.hosts = HostPlan {
        admin: Some("admin.stemic.test".into()),
        support: Some("support.stemic.test".into()),
        isp_base_domains: vec!["stemic.test".into(), "stemic.example".into()],
    };
    isp_api::app(AppState::new(app.app_pool.clone(), config))
}

async fn send(
    router: &axum::Router,
    method: Method,
    path: &str,
    host: &str,
    origin: &str,
    cookie: Option<&str>,
    body: Value,
) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, host)
        .header(header::ORIGIN, origin)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(cookie) = cookie {
        request = request.header(header::COOKIE, cookie);
    }
    let mut request = request.body(Body::from(body.to_string())).unwrap();
    request.extensions_mut().insert(axum::extract::ConnectInfo(
        "127.0.0.1:40000".parse::<std::net::SocketAddr>().unwrap(),
    ));
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn each_kind_of_person_signs_in_on_their_own_address() {
    let Some(app) = common::setup().await else {
        return;
    };
    let router = strict(&app);
    let platform_email = app.create_platform_admin().await;
    let platform = app.login_with_mfa(&platform_email, None).await.0;
    let (tenant, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let label = unique("oxy").replace('_', "-");
    let origin = common::ORIGIN;
    let host = format!("{label}.stemic.test");

    // Platform staff hand out an address; the rules are enforced.
    let path = format!("/api/platform/tenants/{tenant}/hosts");
    let add = |label: &str, base: &str| json!({"label": label, "base_domain": base});
    let (s, b) = send(
        &router,
        Method::POST,
        &path,
        "admin.stemic.test",
        origin,
        Some(&platform),
        add(&label, "stemic.test"),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b:?}");
    assert_eq!(b["host"], host);
    for (l, base, want) in [
        ("admin", "stemic.test", StatusCode::BAD_REQUEST),
        ("www", "stemic.test", StatusCode::BAD_REQUEST),
        ("fine-name", "other.test", StatusCode::BAD_REQUEST),
        (label.as_str(), "stemic.test", StatusCode::CONFLICT),
    ] {
        let (s, b) = send(
            &router,
            Method::POST,
            &path,
            "admin.stemic.test",
            origin,
            Some(&platform),
            add(l, base),
        )
        .await;
        assert_eq!(s, want, "{l}.{base}: {b:?}");
    }
    let (s, _) = send(
        &router,
        Method::POST,
        &path,
        &host,
        origin,
        Some(&owner),
        add("takeover", "stemic.test"),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    // An ISP's own domain is added by hand, and cannot be one of the platform's.
    let own = format!("www.{label}.example.org");
    let (s, _) = send(
        &router,
        Method::POST,
        &path,
        "admin.stemic.test",
        origin,
        Some(&platform),
        json!({"custom_host": own}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    let (s, _) = send(
        &router,
        Method::POST,
        &path,
        "admin.stemic.test",
        origin,
        Some(&platform),
        json!({"custom_host": "x.stemic.test"}),
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (_, listed) = send(
        &router,
        Method::GET,
        &path,
        "admin.stemic.test",
        origin,
        Some(&platform),
        Value::Null,
    )
    .await;
    assert_eq!(listed["items"].as_array().unwrap().len(), 2);

    // Which address is this?
    let who = |h: String| {
        let router = router.clone();
        async move {
            send(
                &router,
                Method::GET,
                "/api/host",
                &h,
                origin,
                None,
                Value::Null,
            )
            .await
            .1
        }
    };
    let w = who(host.clone()).await;
    assert_eq!(w["surface"], "isp");
    assert!(w["slug"].as_str().unwrap().len() > 3);
    assert_eq!(who(own.clone()).await["surface"], "isp");
    assert_eq!(who("admin.stemic.test".into()).await["surface"], "admin");
    assert_eq!(
        who("support.stemic.test".into()).await["surface"],
        "support"
    );
    assert_eq!(who("nobody.stemic.test".into()).await["surface"], "unknown");

    // Sign-in: right person, right address.
    let login = |h: String, email: String| {
        let router = router.clone();
        async move {
            send(
                &router,
                Method::POST,
                "/api/auth/login",
                &h,
                &format!("https://{h}"),
                None,
                json!({"email": email, "password": PASSWORD}),
            )
            .await
            .0
        }
    };
    assert_eq!(
        login(host.clone(), owner_email.clone()).await,
        StatusCode::OK
    );
    assert_eq!(
        login(own.clone(), owner_email.clone()).await,
        StatusCode::OK
    );
    assert_eq!(
        login("admin.stemic.test".into(), platform_email.clone()).await,
        StatusCode::OK
    );
    assert_eq!(
        login("support.stemic.test".into(), platform_email.clone()).await,
        StatusCode::OK
    );
    // Wrong address: refused exactly like a wrong password.
    for (h, email) in [
        ("admin.stemic.test", &owner_email),
        ("support.stemic.test", &owner_email),
        (host.as_str(), &platform_email),
        ("nobody.stemic.test", &owner_email),
        ("nobody.stemic.test", &platform_email),
    ] {
        // A known address with the wrong person is refused like a wrong password; an address that
        // is not ours is refused even earlier, at the origin check.
        let want = if h.starts_with("nobody") {
            StatusCode::FORBIDDEN
        } else {
            StatusCode::UNAUTHORIZED
        };
        assert_eq!(login(h.into(), email.clone()).await, want, "{h}");
    }
    // Another ISP's address does not admit this ISP's owner.
    let platform2 = app.platform_session().await;
    let (tenant2, _) = app.create_isp(&platform2).await;
    let other = format!("{}.stemic.test", unique("other").replace('_', "-"));
    let (s, _) = send(
        &router,
        Method::POST,
        &format!("/api/platform/tenants/{tenant2}/hosts"),
        "admin.stemic.test",
        origin,
        Some(&platform),
        add(other.split('.').next().unwrap(), "stemic.test"),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED);
    assert_eq!(
        login(other.clone(), owner_email.clone()).await,
        StatusCode::UNAUTHORIZED
    );

    // A page on one address cannot act for another.
    let body = json!({"email": owner_email, "password": PASSWORD});
    for (o, want) in [
        (format!("https://{host}"), StatusCode::OK),
        (
            "https://admin.stemic.test".to_string(),
            StatusCode::FORBIDDEN,
        ),
        ("https://evil.test".to_string(), StatusCode::FORBIDDEN),
    ] {
        let (s, _) = send(
            &router,
            Method::POST,
            "/api/auth/login",
            &host,
            &o,
            None,
            body.clone(),
        )
        .await;
        assert_eq!(s, want, "{o}");
    }

    // Taking an address back.
    let (s, _) = send(
        &router,
        Method::DELETE,
        &format!("{path}/{host}"),
        "admin.stemic.test",
        origin,
        Some(&platform),
        Value::Null,
    )
    .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(who(host.clone()).await["surface"], "unknown");
    assert_eq!(
        login(host.clone(), owner_email.clone()).await,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn an_isp_is_told_its_own_address_for_the_links_it_hands_out() {
    let Some(app) = common::setup().await else {
        return;
    };
    let router = strict(&app);
    let platform_email = app.create_platform_admin().await;
    let platform = app.login_with_mfa(&platform_email, None).await.0;
    let (tenant, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let label = unique("oxy").replace('_', "-");
    let host = format!("{label}.stemic.test");
    let origin = common::ORIGIN;

    // Before the platform hands out an address, the page falls back to the one it is on.
    let (s, b) = send(
        &router,
        Method::GET,
        "/api/address",
        "admin.stemic.test",
        origin,
        Some(&owner),
        Value::Null,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b:?}");
    assert!(b["origin"].is_null());

    let path = format!("/api/platform/tenants/{tenant}/hosts");
    let (s, b) = send(
        &router,
        Method::POST,
        &path,
        "admin.stemic.test",
        origin,
        Some(&platform),
        json!({"label": label, "base_domain": "stemic.test"}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b:?}");
    let (s, b) = send(
        &router,
        Method::GET,
        "/api/address",
        &host,
        origin,
        Some(&owner),
        Value::Null,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b:?}");
    assert_eq!(b["origin"], format!("https://{host}"));

    // An ISP's own domain wins over the Stemic name.
    let own = format!("www.{label}.example.org");
    let (s, b) = send(
        &router,
        Method::POST,
        &path,
        "admin.stemic.test",
        origin,
        Some(&platform),
        json!({"custom_host": own}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b:?}");
    let (_, b) = send(
        &router,
        Method::GET,
        "/api/address",
        &host,
        origin,
        Some(&owner),
        Value::Null,
    )
    .await;
    assert_eq!(b["origin"], format!("https://{own}"));

    // With addresses switched off (local development) nothing is rewritten.
    let r = app.get("/api/address", &owner).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert!(r.body["origin"].is_null());
}

#[tokio::test]
async fn the_web_server_may_ask_for_certificates_only_for_names_we_serve() {
    let Some(app) = common::setup().await else {
        return;
    };
    let router = strict(&app);
    let platform_email = app.create_platform_admin().await;
    let platform = app.login_with_mfa(&platform_email, None).await.0;
    let (tenant, _owner_email) = app.create_isp(&platform).await;
    let label = unique("oxy").replace('_', "-");
    let host = format!("{label}.stemic.test");

    let ask = |domain: String| {
        let router = router.clone();
        async move {
            send(
                &router,
                Method::GET,
                &format!("/api/internal/tls-ask?domain={domain}"),
                "api:8787",
                common::ORIGIN,
                None,
                Value::Null,
            )
            .await
            .0
        }
    };
    assert_eq!(ask("admin.stemic.test".into()).await, StatusCode::OK);
    assert_eq!(ask("support.stemic.test".into()).await, StatusCode::OK);
    // A name nobody has been given, and nonsense, are refused.
    assert_eq!(ask(host.clone()).await, StatusCode::NOT_FOUND);
    assert_eq!(ask("evil.example.org".into()).await, StatusCode::NOT_FOUND);
    assert_eq!(ask("not%20a%20host".into()).await, StatusCode::NOT_FOUND);

    let (s, b) = send(
        &router,
        Method::POST,
        &format!("/api/platform/tenants/{tenant}/hosts"),
        "admin.stemic.test",
        common::ORIGIN,
        Some(&platform),
        json!({"label": label, "base_domain": "stemic.test"}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b:?}");
    assert_eq!(ask(host).await, StatusCode::OK);
}
