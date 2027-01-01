//! The router setup preview and dry-run: simulated only, no secret, audited, tenant-scoped, and it can never create a
//! job or reach a router.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{setup, unique};
use isp_api::db::{self, Scope};
use serde_json::{json, Value};
use uuid::Uuid;

async fn router_for(app: &common::TestApp, owner: &str, ip: &str) -> String {
    let made = app
        .post(
            "/api/routers",
            Some(owner),
            json!({
                "metadata": {"name": unique("Router"), "site": "Lab"},
                "connection": {"management_ip": ip, "api_port": 8729,
                    "tls_fingerprint": "ab".repeat(32), "username": "lab-reader", "password": "test-only password"}
            }),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    made.body["id"].as_str().unwrap().to_string()
}

fn hotspot() -> Value {
    json!({"interface": "bridge-hs", "server": "hs1", "profile": "hs-profile", "pool": "hs-pool",
        "network": "10.5.50.0/24", "gateway": "10.5.50.1", "pool_first": "10.5.50.10", "pool_last": "10.5.50.250"})
}

#[tokio::test]
async fn previews_are_simulated_labelled_secretless_and_audited() {
    let Some(app) = setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (tenant, email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&email).await;
    let id = router_for(&app, &owner, "10.9.7.1").await;
    let url = format!("/api/routers/{id}/setup-preview");

    let enabled = app
        .call(
            Method::PUT,
            "/api/services",
            Some(&owner),
            Some(json!({"pppoe_enabled": true, "hotspot_enabled": true})),
        )
        .await;
    assert_eq!(enabled.status, StatusCode::OK, "{:?}", enabled.body);
    let plan = app
        .post(
            "/api/plans",
            Some(&owner),
            json!({"kind": "pppoe", "terms": {"name": "Home 5 Mbps", "price_minor": 150000,
                "period_months": 1, "down_kbps": 5000, "up_kbps": 2000, "grace_days": 3}}),
        )
        .await;
    assert_eq!(plan.status, StatusCode::CREATED, "{:?}", plan.body);
    let plan_id = plan.body["id"].as_str().unwrap().to_string();

    let cases = [
        json!({"kind": "hotspot", "wanted": hotspot()}),
        json!({"kind": "pppoe", "plan_id": plan_id}),
        json!({"kind": "bandwidth_profile", "plan_id": plan_id}),
        json!({"kind": "wireguard_peer"}),
        json!({"kind": "radius", "radius_address": "100.96.0.1"}),
        json!({"kind": "api_ssl"}),
    ];
    for body in cases {
        let kind = body["kind"].as_str().unwrap().to_string();
        let reply = app.post(&url, Some(&owner), body).await;
        assert_eq!(reply.status, StatusCode::OK, "{kind}: {:?}", reply.body);
        let b = &reply.body;
        assert_eq!(b["simulated"], true, "{kind}");
        assert_eq!(b["verified_against_router"], false, "{kind}");
        assert_eq!(b["apply"]["available"], false, "{kind}");
        assert_eq!(b["secrets_included"], false, "{kind}");
        let text = b["script"].as_str().unwrap().to_lowercase();
        assert!(
            !text.contains("test-only password") && !text.contains("private-key"),
            "{kind}"
        );
        let gates = b["gates"].as_array().unwrap();
        assert!(gates
            .iter()
            .any(|g| g["key"] == "independent_review" && g["open"] == false));
        assert!(gates
            .iter()
            .any(|g| g["key"] == "owner_authorisation" && g["open"] == false));
        assert!(gates
            .iter()
            .any(|g| g["key"] == "router_switch" && g["open"] == false));
        assert!(gates
            .iter()
            .any(|g| g["key"] == "server_switch" && g["open"] == false));
        assert!(b["outcome"]["note"]
            .as_str()
            .unwrap()
            .contains("Nothing was sent"));
    }

    // Kind-specific content and checks.
    let p = app
        .post(
            &url,
            Some(&owner),
            json!({"kind": "pppoe", "plan_id": plan_id}),
        )
        .await;
    assert!(p.body["script"]
        .as_str()
        .unwrap()
        .contains("/ppp profile add name=plan-home-5-mbps rate-limit=2000k/5000k"));
    let cert = app
        .post(&url, Some(&owner), json!({"kind": "api_ssl"}))
        .await;
    let text = cert.body["script"].as_str().unwrap();
    assert!(
        text.contains("/certificate sign stemic-api ca=stemic-ca")
            && text.contains("certificate print detail")
            && text.contains("address=100.96.0.1/32")
    );
    let peer = app
        .post(&url, Some(&owner), json!({"kind": "wireguard_peer"}))
        .await;
    assert_eq!(peer.body["checks_passed"], false);
    let radius = app
        .post(&url, Some(&owner), json!({"kind": "radius"}))
        .await;
    assert_eq!(radius.body["checks_passed"], false);

    // Bad input is refused.
    for bad in [
        json!({"kind": "wipe"}),
        json!({"kind": "pppoe"}),
        json!({"kind": "hotspot"}),
        json!({"kind": "api_ssl", "allowed_from": "8.8.8.0/24"}),
        json!({"kind": "pppoe", "plan_id": plan_id, "extra": 1}),
    ] {
        let r = app.post(&url, Some(&owner), bad.clone()).await;
        assert!(
            r.status == StatusCode::BAD_REQUEST || r.status == StatusCode::UNPROCESSABLE_ENTITY,
            "{bad}: {:?}",
            r.status
        );
    }
    let unknown_plan = app
        .post(
            &url,
            Some(&owner),
            json!({"kind": "pppoe", "plan_id": Uuid::new_v4()}),
        )
        .await;
    assert_eq!(unknown_plan.status, StatusCode::NOT_FOUND);

    // Only a fixed word is audited. No job and no change run was created. Read through the application role
    // scoped to this ISP.
    let owner_id: Uuid = app.get("/api/auth/me", &owner).await.body["user_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            user_id: Some(owner_id),
            tenant_id: Some(tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let actions: Vec<(String,)> = sqlx::query_as(
        "SELECT details::text FROM isp.audit_log WHERE tenant_id = $1 AND action = 'router.setup_preview'",
    )
    .bind(tenant)
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert!(actions.len() >= 6, "{}", actions.len());
    assert!(actions
        .iter()
        .all(|(d,)| d.contains("kind") && !d.contains("bridge-hs") && !d.contains("Home")));
    let jobs: i64 = sqlx::query_scalar("SELECT count(*) FROM isp.router_jobs WHERE tenant_id = $1")
        .bind(tenant)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let runs: i64 =
        sqlx::query_scalar("SELECT count(*) FROM isp.router_change_runs WHERE tenant_id = $1")
            .bind(tenant)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    tx.commit().await.unwrap();
    assert_eq!((jobs, runs), (0, 0));
}

#[tokio::test]
async fn another_isp_and_anonymous_callers_cannot_preview() {
    let Some(app) = setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (_, email_a) = app.create_isp(&platform).await;
    let (_, email_b) = app.create_isp(&platform).await;
    let a = app.owner_session(&email_a).await;
    let b = app.owner_session(&email_b).await;
    let id = router_for(&app, &a, "10.9.7.2").await;
    let url = format!("/api/routers/{id}/setup-preview");
    let other = app.post(&url, Some(&b), json!({"kind": "api_ssl"})).await;
    assert_eq!(other.status, StatusCode::NOT_FOUND);
    let anon = app.post(&url, None, json!({"kind": "api_ssl"})).await;
    assert_eq!(anon.status, StatusCode::UNAUTHORIZED);
}
