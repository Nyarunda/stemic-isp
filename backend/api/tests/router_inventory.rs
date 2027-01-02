//! Real PostgreSQL and HTTP tests. Inventory must never dial a router.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{setup, test_keyring, unique, PASSWORD};
use isp_api::db::{begin_scoped, Scope};
use isp_api::secrets_store;
use serde_json::{json, Value};
use uuid::Uuid;

fn connection(ip: &str, password: &str) -> Value {
    json!({
        "management_ip": ip, "api_port": 8729,
        "tls_fingerprint": "ab".repeat(32),
        "username": "lab-reader", "password": password
    })
}

#[tokio::test]
async fn inventory_is_tenant_scoped_and_credentials_are_write_only() {
    let Some(app) = setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (tenant, owner) = app.create_isp(&platform).await;
    let (_, other_owner) = app.create_isp(&platform).await;
    let cookie = app.owner_session(&owner).await;
    let other = app.owner_session(&other_owner).await;
    let password = "test-only router password";
    let request = json!({
        "metadata": {"name":"Core","site":"Lab"},
        "connection": connection("192.168.88.1", password)
    });
    let created = app
        .post("/api/routers", Some(&cookie), request.clone())
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    let id = created.body["id"].as_str().unwrap();
    let path = format!("/api/routers/{id}");
    assert_eq!(created.body["revision"], 1);
    assert!(!created.body.to_string().contains(password));
    assert!(created.body.get("username").is_none());
    assert!(created.body.get("credential_name").is_none());
    let list = app.get("/api/routers", &cookie).await;
    assert_eq!(list.status, StatusCode::OK);
    assert_eq!(list.body.as_array().unwrap().len(), 1);
    assert!(!list.body.to_string().contains(password));
    assert_eq!(app.get(&path, &other).await.status, StatusCode::NOT_FOUND);
    assert_eq!(app.get("/api/routers", &other).await.body, json!([]));
    assert_eq!(
        app.post("/api/routers", Some(&other), request.clone())
            .await
            .status,
        StatusCode::CREATED
    );
    assert_eq!(
        app.post("/api/routers", Some(&cookie), request.clone())
            .await
            .status,
        StatusCode::CONFLICT
    );

    let name = format!("router.{id}");
    let mut tx = begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let ciphertext: Vec<u8> =
        sqlx::query_scalar("SELECT ciphertext FROM isp.secrets WHERE tenant_id=$1 AND name=$2")
            .bind(tenant)
            .bind(&name)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert!(!String::from_utf8_lossy(&ciphertext).contains(password));
    let plain = secrets_store::get(&mut tx, &test_keyring(1), tenant, &name)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&plain).unwrap()["password"],
        password
    );
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM isp.secrets WHERE tenant_id=$1 AND name LIKE 'router.%'",
    )
    .bind(tenant)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        count, 1,
        "failed registration must roll back its credential"
    );
    tx.commit().await.unwrap();

    let generic = app
        .call(
            Method::PUT,
            &format!("/api/secrets/{name}"),
            Some(&cookie),
            Some(json!({"value":"overwrite"})),
        )
        .await;
    assert_eq!(generic.status, StatusCode::FORBIDDEN);
    assert!(!app
        .get("/api/secrets", &cookie)
        .await
        .body
        .to_string()
        .contains(&name));

    let updated = app
        .call(
            Method::PATCH,
            &path,
            Some(&cookie),
            Some(json!({
                "revision":1, "metadata":{"name":"Core renamed","site":"New site"}
            })),
        )
        .await;
    assert_eq!(updated.status, StatusCode::OK, "{:?}", updated.body);
    assert_eq!(updated.body["revision"], 2);
    let rotate = format!("{path}/credentials");
    let stale = app
        .call(
            Method::PUT,
            &rotate,
            Some(&cookie),
            Some(json!({
                "revision":1,"connection":connection("10.0.0.2","replacement")
            })),
        )
        .await;
    assert_eq!(stale.status, StatusCode::CONFLICT);
    let forged = app
        .call(
            Method::PUT,
            &rotate,
            Some(&other),
            Some(json!({
                "revision":2,"connection":connection("10.0.0.2","replacement")
            })),
        )
        .await;
    assert_eq!(forged.status, StatusCode::NOT_FOUND);
    let rotated = app
        .call(
            Method::PUT,
            &rotate,
            Some(&cookie),
            Some(json!({
                "revision":2,"connection":connection("10.0.0.2","replacement")
            })),
        )
        .await;
    assert_eq!(rotated.status, StatusCode::OK, "{:?}", rotated.body);
    assert_eq!(rotated.body["revision"], 3);
    assert_eq!(rotated.body["management_ip"], "10.0.0.2");
    let mut tx = begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let plain = secrets_store::get(&mut tx, &test_keyring(1), tenant, &name)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&plain).unwrap()["password"],
        "replacement"
    );
    tx.commit().await.unwrap();
    let retired = app
        .post(
            &format!("{path}/retire"),
            Some(&cookie),
            json!({"revision":3}),
        )
        .await;
    assert_eq!(retired.status, StatusCode::OK, "{:?}", retired.body);
    assert!(retired.body["retired_at"].is_string());
    let blocked = app
        .call(
            Method::PATCH,
            &path,
            Some(&cookie),
            Some(json!({
                "revision":4,"metadata":{"name":"Revive","site":""}
            })),
        )
        .await;
    assert!(matches!(
        blocked.status,
        StatusCode::CONFLICT | StatusCode::NOT_FOUND
    ));
    let log = app.get("/api/audit", &cookie).await.body.to_string();
    assert!(
        log.contains("routers.register")
            && log.contains("routers.credentials_rotate")
            && log.contains("routers.retire")
    );
    assert!(!log.contains(password) && !log.contains("replacement"));
}

#[tokio::test]
async fn router_permissions_and_unsafe_endpoints_are_rejected() {
    let Some(app) = setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (tenant, owner) = app.create_isp(&platform).await;
    let cookie = app.owner_session(&owner).await;
    let tech = format!("{}@isp.test", unique("tech"));
    let finance = format!("{}@isp.test", unique("finance"));
    let admin = format!("{}@isp.test", unique("admin"));
    app.invite_member(&cookie, &tech, "technician").await;
    app.invite_member(&cookie, &finance, "finance").await;
    app.invite_member(&cookie, &admin, "admin").await;
    let tech = app.login(&tech, PASSWORD).await.cookie().unwrap();
    let finance = app.owner_session(&finance).await;
    let admin = app.login(&admin, PASSWORD).await.cookie().unwrap();
    let request = json!({"metadata":{"name":"Lab"},"connection":connection("10.0.0.3","password")});
    assert_eq!(app.get("/api/routers", &tech).await.status, StatusCode::OK);
    assert_eq!(
        app.get("/api/routers", &finance).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.post("/api/routers", Some(&tech), request.clone())
            .await
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.post("/api/routers", Some(&admin), request.clone())
            .await
            .error(),
        "mfa_setup_required"
    );
    assert_ne!(
        app.post("/api/routers", Some(&platform), request.clone())
            .await
            .status,
        StatusCode::CREATED
    );
    for ip in ["127.0.0.1", "169.254.169.254", "8.8.8.8", "router.example"] {
        let bad = json!({"metadata":{"name":"Bad"},"connection":connection(ip,"password")});
        assert_eq!(
            app.post("/api/routers", Some(&cookie), bad).await.status,
            StatusCode::BAD_REQUEST
        );
    }

    let mut tx = begin_scoped(&app.app_pool, &Scope::default())
        .await
        .unwrap();
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM isp.routers WHERE tenant_id=$1")
        .bind(tenant)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(count, 0);
    let denied=sqlx::query("INSERT INTO isp.routers(tenant_id,id,name,management_ip,tls_fingerprint,credential_name,created_by) VALUES($1,$2,'forged','10.0.0.1',$3,$4,$5)")
        .bind(tenant).bind(Uuid::new_v4()).bind("ab".repeat(32)).bind("router.forged").bind(Uuid::new_v4()).execute(&mut *tx).await;
    assert!(denied.is_err());
    tx.rollback().await.unwrap();
}

#[tokio::test]
async fn the_routeros_version_is_recorded_as_told_and_version_6_is_refused() {
    let Some(app) = setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (_, owner) = app.create_isp(&platform).await;
    let cookie = app.owner_session(&owner).await;
    let body = |ip: &str, version: Value| {
        json!({"metadata":{"name":unique("Ros"),"site":"","routeros_major":version},
            "connection":connection(ip,"password")})
    };

    // 6 cannot join the WireGuard tunnel; anything but 6 or 7 is not a version.
    for bad in [json!(6), json!(5), json!(8)] {
        let r = app
            .post("/api/routers", Some(&cookie), body("10.7.0.1", bad))
            .await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{:?}", r.body);
    }
    // Not stated is allowed and stays unknown; 7 is kept.
    let unknown = app
        .post("/api/routers", Some(&cookie), body("10.7.0.2", Value::Null))
        .await;
    assert_eq!(unknown.status, StatusCode::CREATED, "{:?}", unknown.body);
    assert_eq!(unknown.body["routeros_major"], Value::Null);
    let seven = app
        .post("/api/routers", Some(&cookie), body("10.7.0.3", json!(7)))
        .await;
    assert_eq!(seven.status, StatusCode::CREATED, "{:?}", seven.body);
    assert_eq!(seven.body["routeros_major"], 7);

    // Editing can set it, and 6 is refused there too.
    let id = unknown.body["id"].as_str().unwrap();
    let set = app
        .call(
            Method::PATCH,
            &format!("/api/routers/{id}"),
            Some(&cookie),
            Some(json!({"revision": unknown.body["revision"],
                "metadata":{"name":"Renamed","site":"","routeros_major":7}})),
        )
        .await;
    assert_eq!(set.status, StatusCode::OK, "{:?}", set.body);
    assert_eq!(set.body["routeros_major"], 7);
    let six = app
        .call(
            Method::PATCH,
            &format!("/api/routers/{id}"),
            Some(&cookie),
            Some(json!({"revision": set.body["revision"],
                "metadata":{"name":"Renamed","site":"","routeros_major":6}})),
        )
        .await;
    assert_eq!(six.status, StatusCode::BAD_REQUEST);
}
