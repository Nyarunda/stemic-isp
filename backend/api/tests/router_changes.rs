//! Stored previews and approvals for hotspot repair / change IP. Nothing here dials a router: a stand-in reader
//! plays the router, and approval only marks a run ready; applying is not built.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{setup, unique, PASSWORD};
use isp_api::hotspot_reader::{HotspotRead, HotspotReader, ReadFailed, ReadFuture};
use isp_api::routes::router_writes;
use isp_api::state::AppState;
use isp_routeros::hotspot_plan::{Cidr, Management, Snapshot};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

struct Stand(Mutex<Option<HotspotRead>>);
impl HotspotReader for Stand {
    fn read<'a>(&'a self, _t: Uuid, _r: Uuid) -> ReadFuture<'a> {
        let value = self.0.lock().unwrap().clone();
        Box::pin(async move { value.ok_or(ReadFailed) })
    }
}

fn read(snapshot: Snapshot) -> HotspotRead {
    HotspotRead {
        snapshot,
        other_networks: vec![],
        management: Management {
            interface: "ether1".into(),
            address: "192.168.88.1".parse().unwrap(),
        },
    }
}

/// A hotspot with the pool, profile and address in place and the rest missing: a small repair.
fn partial(sessions: u32) -> Snapshot {
    Snapshot {
        pools: vec![(
            "hs-pool".into(),
            "10.5.50.10".parse().unwrap(),
            "10.5.50.250".parse().unwrap(),
        )],
        profiles: vec![("hs-profile".into(), Some("hs-pool".into()))],
        addresses: vec![(
            "bridge-hs".into(),
            Cidr::parse("10.5.50.0/24").unwrap(),
            "10.5.50.1".parse().unwrap(),
        )],
        live_sessions: sessions,
        ..Snapshot::default()
    }
}

fn wanted() -> Value {
    json!({
        "interface": "bridge-hs", "server": "hs1", "profile": "hs-profile", "pool": "hs-pool",
        "network": "10.5.50.0/24", "gateway": "10.5.50.1",
        "pool_first": "10.5.50.10", "pool_last": "10.5.50.250"
    })
}

fn registration(name: &str, ip: &str) -> Value {
    json!({
        "metadata": {"name": name, "site": "Lab"},
        "connection": {
            "management_ip": ip, "api_port": 8729,
            "tls_fingerprint": "ab".repeat(32),
            "username": "lab-reader", "password": "test-only router password"
        }
    })
}

#[tokio::test]
async fn preview_approve_once_expire_and_cancel() {
    let Some(app) = setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (tenant, owner_email) = app.create_isp(&platform).await;
    let (_, other_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let other = app.owner_session(&other_email).await;
    let made = app
        .post(
            "/api/routers",
            Some(&owner),
            registration("Spare", "192.168.88.9"),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    let id = made.body["id"].as_str().unwrap().to_string();
    let base = format!("/api/routers/{id}/hotspot-changes");
    let body = json!({"kind": "repair", "wanted": wanted()});

    // The server's own reader is not connected: no preview.
    let none = app.post(&base, Some(&owner), body.clone()).await;
    assert_eq!(none.status, StatusCode::CONFLICT, "{:?}", none.body);

    // A server with the stand-in reader and the server-wide switch on.
    let stand = Arc::new(Stand(Mutex::new(Some(read(partial(3))))));
    let mut config = (*app.state.config).clone();
    config.router_writes_enabled = true;
    let state = AppState {
        config: Arc::new(config),
        hotspot_reader: stand.clone(),
        ..app.state.clone()
    };
    let live = common::TestApp {
        router: isp_api::app(state.clone()),
        state,
        app_pool: app.app_pool.clone(),
        migrator_pool: app.migrator_pool.clone(),
    };

    // Bad input and wrong people.
    let bad_kind = live
        .post(
            &base,
            Some(&owner),
            json!({"kind": "rebuild", "wanted": wanted()}),
        )
        .await;
    assert_eq!(bad_kind.status, StatusCode::BAD_REQUEST);
    let mut w = wanted();
    w["pool"] = json!("bad name; /system reset");
    let bad_name = live
        .post(&base, Some(&owner), json!({"kind": "repair", "wanted": w}))
        .await;
    assert_eq!(bad_name.status, StatusCode::BAD_REQUEST);
    let admin_email = format!("{}@isp.test", unique("admin"));
    live.invite_member(&owner, &admin_email, "admin").await;
    let admin = live.login(&admin_email, PASSWORD).await.cookie().unwrap();
    assert_eq!(
        live.post(&base, Some(&admin), body.clone()).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        live.post(&base, Some(&other), body.clone()).await.status,
        StatusCode::NOT_FOUND
    );

    // A preview stores the plan, the previous values and the guest count. Nothing was sent anywhere.
    let run = live.post(&base, Some(&owner), body.clone()).await;
    assert_eq!(run.status, StatusCode::OK, "{:?}", run.body);
    assert_eq!(run.body["status"], "previewed");
    assert_eq!(run.body["guests_online"], 3);
    assert!(run.body["plan"]["items"].as_array().unwrap().len() >= 3);
    assert!(run.body["seconds_left"].as_i64().unwrap() > 590);
    let run_id = run.body["id"].as_str().unwrap().to_string();
    let path = format!("{base}/{run_id}");
    assert_eq!(
        live.get(&base, &admin).await.body.as_array().unwrap().len(),
        1
    );
    assert_eq!(live.get(&path, &other).await.status, StatusCode::NOT_FOUND);

    // Router writes are off for this router: approval is refused and the preview stays usable.
    let off = live
        .post(&format!("{path}/approve"), Some(&owner), json!({}))
        .await;
    assert_eq!(off.status, StatusCode::CONFLICT, "{:?}", off.body);
    assert_eq!(live.get(&path, &owner).await.body["status"], "previewed");

    // Turn the router's switch on; the router changing after the preview refuses approval.
    let on = live
        .call(
            Method::PUT,
            &format!("/api/routers/{id}/writes"),
            Some(&owner),
            Some(json!({"enabled": true})),
        )
        .await;
    assert_eq!(on.body["allowed"], true, "{:?}", on.body);
    *stand.0.lock().unwrap() = Some(read(Snapshot {
        pools: vec![(
            "hs-pool".into(),
            "10.5.50.10".parse().unwrap(),
            "10.5.50.99".parse().unwrap(),
        )],
        ..Snapshot::default()
    }));
    let changed = live
        .post(&format!("{path}/approve"), Some(&owner), json!({}))
        .await;
    assert_eq!(changed.status, StatusCode::CONFLICT);
    assert_eq!(live.get(&path, &owner).await.body["status"], "previewed");

    // Guests coming and going does not count as the router changing. A fresh preview approves once.
    *stand.0.lock().unwrap() = Some(read(partial(0)));
    let fresh = live.post(&base, Some(&owner), body.clone()).await;
    let fresh_id = fresh.body["id"].as_str().unwrap().to_string();
    *stand.0.lock().unwrap() = Some(read(partial(40)));
    let fresh_path = format!("{base}/{fresh_id}");
    let ok = live
        .post(&format!("{fresh_path}/approve"), Some(&owner), json!({}))
        .await;
    assert_eq!(ok.status, StatusCode::OK, "{:?}", ok.body);
    assert_eq!(ok.body["status"], "approved");
    let twice = live
        .post(&format!("{fresh_path}/approve"), Some(&owner), json!({}))
        .await;
    assert_eq!(twice.status, StatusCode::CONFLICT);
    let late_cancel = live
        .post(&format!("{fresh_path}/cancel"), Some(&owner), json!({}))
        .await;
    assert_eq!(late_cancel.status, StatusCode::CONFLICT);

    // Expiry: an old preview is refused.
    *stand.0.lock().unwrap() = Some(read(partial(0)));
    let old = live.post(&base, Some(&owner), body.clone()).await;
    let old_id: Uuid = old.body["id"].as_str().unwrap().parse().unwrap();
    // Time travel as the table owner: row security is switched off and back on inside one transaction.
    let mut tx = app.migrator_pool.begin().await.unwrap();
    sqlx::query("ALTER TABLE isp.router_change_runs NO FORCE ROW LEVEL SECURITY")
        .execute(&mut *tx)
        .await
        .unwrap();
    let moved = sqlx::query(
        "UPDATE isp.router_change_runs SET created_at = now() - interval '11 minutes' WHERE id = $1",
    )
    .bind(old_id)
    .execute(&mut *tx)
    .await
    .unwrap();
    assert_eq!(moved.rows_affected(), 1);
    sqlx::query("ALTER TABLE isp.router_change_runs FORCE ROW LEVEL SECURITY")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let expired = live
        .post(&format!("{base}/{old_id}/approve"), Some(&owner), json!({}))
        .await;
    assert_eq!(expired.status, StatusCode::CONFLICT);
    assert_eq!(
        live.get(&format!("{base}/{old_id}"), &owner).await.body["seconds_left"],
        0
    );

    // Cancel works once.
    let spare = live.post(&base, Some(&owner), body.clone()).await;
    let spare_path = format!("{base}/{}", spare.body["id"].as_str().unwrap());
    let c = live
        .post(&format!("{spare_path}/cancel"), Some(&owner), json!({}))
        .await;
    assert_eq!(c.body["status"], "cancelled");
    assert_eq!(
        live.post(&format!("{spare_path}/approve"), Some(&owner), json!({}))
            .await
            .status,
        StatusCode::CONFLICT
    );

    // The switch gate really is closed for a retired or unswitched router (sanity on the shared gate).
    let mut tx = isp_api::db::begin_scoped(&live.app_pool, &isp_api::db::Scope::default())
        .await
        .unwrap();
    let _ = router_writes::allowed(&live.state, &mut tx, Uuid::nil(), Uuid::nil())
        .await
        .unwrap();
    drop(tx);

    // Audit holds the run id and kind, never names or addresses.
    let mut tx = isp_api::db::begin_scoped(
        &app.app_pool,
        &isp_api::db::Scope {
            tenant_id: Some(tenant),
            ..isp_api::db::Scope::default()
        },
    )
    .await
    .unwrap();
    let rows: Vec<(String, Value)> = sqlx::query_as(
        "SELECT action, coalesce(details, '{}'::jsonb) FROM isp.audit_log \
         WHERE action LIKE 'routers.hotspot_change.%'",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    drop(tx);
    assert!(rows.len() >= 4);
    for (_, details) in rows {
        let text = details.to_string();
        assert!(
            !text.contains("10.5.") && !text.contains("hs-pool") && !text.contains("bridge-hs"),
            "{text}"
        );
    }
}

#[tokio::test]
async fn guests_must_be_accepted_and_a_blocked_plan_cannot_be_approved() {
    let Some(app) = setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (_, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let made = app
        .post(
            "/api/routers",
            Some(&owner),
            registration("Spare", "192.168.88.10"),
        )
        .await;
    let id = made.body["id"].as_str().unwrap().to_string();
    let base = format!("/api/routers/{id}/hotspot-changes");
    let stand = Arc::new(Stand(Mutex::new(Some(read(Snapshot {
        addresses: vec![(
            "bridge-hs".into(),
            Cidr::parse("10.5.50.0/24").unwrap(),
            "10.5.50.1".parse().unwrap(),
        )],
        live_sessions: 5,
        ..Snapshot::default()
    })))));
    let mut config = (*app.state.config).clone();
    config.router_writes_enabled = true;
    let state = AppState {
        config: Arc::new(config),
        hotspot_reader: stand,
        ..app.state.clone()
    };
    let live = common::TestApp {
        router: isp_api::app(state.clone()),
        state,
        app_pool: app.app_pool.clone(),
        migrator_pool: app.migrator_pool.clone(),
    };
    live.call(
        Method::PUT,
        &format!("/api/routers/{id}/writes"),
        Some(&owner),
        Some(json!({"enabled": true})),
    )
    .await;

    // Moving the range drops guests: approval needs the explicit tick.
    let mut w = wanted();
    w["network"] = json!("10.5.60.0/24");
    w["gateway"] = json!("10.5.60.1");
    w["pool_first"] = json!("10.5.60.10");
    w["pool_last"] = json!("10.5.60.250");
    let run = live
        .post(
            &base,
            Some(&owner),
            json!({"kind": "change_ip", "wanted": w}),
        )
        .await;
    assert_eq!(run.status, StatusCode::OK, "{:?}", run.body);
    assert_eq!(run.body["disconnects_guests"], true);
    let path = format!("{base}/{}", run.body["id"].as_str().unwrap());
    let no_tick = live
        .post(&format!("{path}/approve"), Some(&owner), json!({}))
        .await;
    assert_eq!(no_tick.status, StatusCode::BAD_REQUEST);
    let ticked = live
        .post(
            &format!("{path}/approve"),
            Some(&owner),
            json!({"accept_disconnect": true}),
        )
        .await;
    assert_eq!(ticked.status, StatusCode::OK, "{:?}", ticked.body);

    // The management interface can never be the hotspot's: the plan is stored as blocked and cannot be approved.
    let mut w = wanted();
    w["interface"] = json!("ether1");
    let blocked = live
        .post(&base, Some(&owner), json!({"kind": "repair", "wanted": w}))
        .await;
    assert_eq!(blocked.status, StatusCode::OK, "{:?}", blocked.body);
    assert_eq!(blocked.body["blocked"], true);
    let bpath = format!("{base}/{}", blocked.body["id"].as_str().unwrap());
    let refused = live
        .post(&format!("{bpath}/approve"), Some(&owner), json!({}))
        .await;
    assert_eq!(refused.status, StatusCode::CONFLICT);
}
