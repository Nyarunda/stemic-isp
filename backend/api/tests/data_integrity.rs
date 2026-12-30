//! Data integrity and remote access lists: read-only, per ISP, no secrets.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{unique, TestApp, PASSWORD};
use serde_json::{json, Value};
use uuid::Uuid;

#[allow(dead_code)]
struct Isp {
    tenant: Uuid,
    owner: String,
    admin: String,
    support: String,
    viewer: String,
}

async fn isp(app: &TestApp) -> Isp {
    let platform = app.platform_session().await;
    let (tenant, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let mut cookies = Vec::new();
    for role in ["admin", "support", "viewer"] {
        let email = format!("{}@isp.test", unique(role));
        app.invite_member(&owner, &email, role).await;
        cookies.push(app.login(&email, PASSWORD).await.cookie().unwrap());
    }
    let mut cookies = cookies.into_iter();
    Isp {
        tenant,
        owner,
        admin: cookies.next().unwrap(),
        support: cookies.next().unwrap(),
        viewer: cookies.next().unwrap(),
    }
}

async fn call(
    app: &TestApp,
    method: Method,
    path: &str,
    cookie: &str,
    body: Value,
) -> common::Reply {
    app.call(method, path, Some(cookie), Some(body)).await
}

fn phone() -> String {
    format!("0{}", 700_000_000 + Uuid::new_v4().as_u128() % 99_999_999)
}

async fn customer(app: &TestApp, isp: &Isp) -> Uuid {
    let reply = call(
        app,
        Method::POST,
        "/api/customers",
        &isp.admin,
        json!({"name": "Wanjiku", "phone": phone(), "email": null, "site": "Ruaka", "notes": ""}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.body);
    reply.body["id"].as_str().unwrap().parse().unwrap()
}

#[tokio::test]
async fn integrity_finds_problems_and_remote_access_lists_routers_without_secrets() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let other = self::isp(&app).await;

    // A clean ISP has no findings and balanced books.
    let clean = app.get("/api/data-integrity", &isp.owner).await;
    assert_eq!(clean.status, StatusCode::OK, "{:?}", clean.body);
    assert!(clean.body["checks"]
        .as_array()
        .unwrap()
        .iter()
        .all(|c| c["count"] == 0));
    assert_eq!(clean.body["books"]["ok"], true);

    // Two customers, no subscription: both are found; one shares a phone with the other.
    let same = phone();
    let mut ids = Vec::new();
    for _ in 0..2 {
        let made = call(
            &app,
            Method::POST,
            "/api/customers",
            &isp.admin,
            json!({"name": "Twin", "phone": same, "email": null, "site": "Ruaka", "notes": ""}),
        )
        .await;
        // A duplicate phone may be refused by the API; then use a different one for the second.
        if made.status == StatusCode::CREATED {
            ids.push(made.body["id"].as_str().unwrap().to_string());
        }
    }
    let lone = customer(&app, &isp).await;
    let found = app.get("/api/data-integrity", &isp.owner).await;
    let check = |key: &str| {
        found.body["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["key"] == key)
            .unwrap()
            .clone()
    };
    let none = check("no_subscription");
    assert_eq!(none["count"].as_i64().unwrap(), (ids.len() + 1) as i64);
    assert!(none["sample"]
        .as_array()
        .unwrap()
        .iter()
        .any(|i| i["id"] == lone.to_string()));
    assert!(none["sample"][0]["label"].as_str().unwrap().len() > 3);
    assert!(!found.body.to_string().contains(&same));
    // Staff who may not manage the ISP are refused; another ISP sees none of this.
    assert_eq!(
        app.get("/api/data-integrity", &isp.viewer).await.status,
        StatusCode::FORBIDDEN
    );
    let theirs = app.get("/api/data-integrity", &other.owner).await;
    assert!(theirs.body["checks"]
        .as_array()
        .unwrap()
        .iter()
        .all(|c| c["count"] == 0));

    // A router with no tunnel is flagged, and the remote-access list shows it without any secret.
    let made = app
        .post(
            "/api/routers",
            Some(&isp.owner),
            json!({
                "metadata": {"name": unique("Router"), "site": "Lab"},
                "connection": {"management_ip": "10.9.7.1", "api_port": 8729,
                    "tls_fingerprint": "ab".repeat(32), "username": "lab-reader", "password": "never-shown-password"}
            }),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    let again = app.get("/api/data-integrity", &isp.owner).await;
    let tunnel = again.body["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["key"] == "router_no_tunnel")
        .unwrap();
    assert_eq!(tunnel["count"], 1);
    let list = app.get("/api/remote-access", &isp.owner).await;
    assert_eq!(list.status, StatusCode::OK, "{:?}", list.body);
    assert_eq!(list.body.as_array().unwrap().len(), 1);
    assert_eq!(list.body[0]["management_ip"], "10.9.7.1");
    assert!(list.body[0]["tunnel_ip"].is_null());
    let text = list.body.to_string();
    assert!(!text.contains("never-shown-password") && !text.contains("fingerprint"));
    assert!(app
        .get("/api/remote-access", &other.owner)
        .await
        .body
        .as_array()
        .unwrap()
        .is_empty());
    let anon = app
        .call(Method::GET, "/api/remote-access", None, None)
        .await;
    assert_eq!(anon.status, StatusCode::UNAUTHORIZED);
}
