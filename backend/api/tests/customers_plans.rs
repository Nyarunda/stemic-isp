//! Customers, service plans and service setup: roles, validation, account
//! numbers, status changes, erasure, audit content and isolation between ISPs.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{unique, TestApp, PASSWORD};
use isp_api::db::{self, Scope};
use serde_json::{json, Value};
use uuid::Uuid;

/// Independent Luhn check, so the test does not trust the database function.
fn luhn_valid(number: &str) -> bool {
    if number.len() != 7 || !number.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let sum: u32 = number
        .bytes()
        .rev()
        .enumerate()
        .map(|(i, b)| {
            let digit = u32::from(b - b'0');
            if i % 2 == 1 {
                let doubled = digit * 2;
                if doubled > 9 {
                    doubled - 9
                } else {
                    doubled
                }
            } else {
                digit
            }
        })
        .sum();
    sum.is_multiple_of(10)
}

fn phone() -> String {
    format!("0{}", 700_000_000 + Uuid::new_v4().as_u128() % 99_999_999)
}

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

async fn enable_services(app: &TestApp, cookie: &str) {
    let reply = call(
        app,
        Method::PUT,
        "/api/services",
        cookie,
        json!({"pppoe_enabled": true, "hotspot_enabled": true}),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
}

fn monthly(name: &str) -> Value {
    json!({
        "kind": "pppoe",
        "terms": {
            "name": name, "price_minor": 150000, "period_months": 1,
            "down_kbps": 5000, "up_kbps": 2000, "grace_days": 3
        }
    })
}

fn customer(name: &str, phone: &str) -> Value {
    json!({"name": name, "phone": phone, "email": null, "site": "Ruaka", "notes": ""})
}

#[tokio::test]
async fn services_must_be_enabled_and_only_admins_write() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;

    // Setup starts with nothing enabled, and plans cannot be added yet.
    let services = app.get("/api/services", &isp.viewer).await;
    assert_eq!(services.status, StatusCode::OK);
    assert_eq!(
        services.body,
        json!({"pppoe_enabled": false, "hotspot_enabled": false})
    );
    let early = call(
        &app,
        Method::POST,
        "/api/plans",
        &isp.admin,
        monthly("Early"),
    )
    .await;
    assert_eq!(early.status, StatusCode::CONFLICT, "{:?}", early.body);

    // Read-only roles cannot change setup; an admin can.
    for cookie in [&isp.support, &isp.viewer] {
        let denied = call(
            &app,
            Method::PUT,
            "/api/services",
            cookie,
            json!({"pppoe_enabled": true, "hotspot_enabled": false}),
        )
        .await;
        assert_eq!(denied.status, StatusCode::FORBIDDEN);
    }
    enable_services(&app, &isp.admin).await;
    let services = app.get("/api/services", &isp.support).await;
    assert_eq!(
        services.body,
        json!({"pppoe_enabled": true, "hotspot_enabled": true})
    );

    // Only owner and admin write plans; everyone can read them.
    let name = unique("Home");
    let created = call(&app, Method::POST, "/api/plans", &isp.admin, monthly(&name)).await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    let owner_plan = call(
        &app,
        Method::POST,
        "/api/plans",
        &isp.owner,
        monthly(&unique("Owner")),
    )
    .await;
    assert_eq!(
        owner_plan.status,
        StatusCode::CREATED,
        "{:?}",
        owner_plan.body
    );
    for cookie in [&isp.support, &isp.viewer] {
        let denied = call(
            &app,
            Method::POST,
            "/api/plans",
            cookie,
            monthly(&unique("No")),
        )
        .await;
        assert_eq!(denied.status, StatusCode::FORBIDDEN);
        let list = app.get("/api/plans", cookie).await;
        assert_eq!(list.status, StatusCode::OK);
        assert_eq!(list.body.as_array().unwrap().len(), 2);
    }

    // Turning a service off stops new plans of that kind.
    let off = call(
        &app,
        Method::PUT,
        "/api/services",
        &isp.owner,
        json!({"pppoe_enabled": false, "hotspot_enabled": true}),
    )
    .await;
    assert_eq!(off.status, StatusCode::OK);
    let blocked = call(
        &app,
        Method::POST,
        "/api/plans",
        &isp.admin,
        monthly(&unique("Off")),
    )
    .await;
    assert_eq!(blocked.status, StatusCode::CONFLICT);
    assert_eq!(
        app.get("/api/plans", &isp.admin)
            .await
            .body
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[tokio::test]
async fn plans_are_validated_versioned_and_retired_not_deleted() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    enable_services(&app, &isp.admin).await;

    for (label, body) in [
        (
            "hotspot with a monthly period",
            json!({"kind": "hotspot", "terms": {"name": "X", "price_minor": 100, "period_months": 1,
                "duration_minutes": 60, "down_kbps": 1000, "up_kbps": 1000}}),
        ),
        (
            "speeds after a cap, no cap",
            json!({"kind": "pppoe", "terms": {"name": "X", "price_minor": 100, "period_months": 1,
                "down_kbps": 1000, "up_kbps": 1000, "fup_down_kbps": 500, "fup_up_kbps": 500}}),
        ),
        (
            "cap speed not lower than the plan",
            json!({"kind": "pppoe", "terms": {"name": "X", "price_minor": 100, "period_months": 1,
                "down_kbps": 1000, "up_kbps": 1000, "data_cap_mb": 10,
                "fup_down_kbps": 1000, "fup_up_kbps": 500}}),
        ),
        (
            "negative price",
            json!({"kind": "pppoe", "terms": {"name": "X", "price_minor": -1, "period_months": 1,
                "down_kbps": 1000, "up_kbps": 1000}}),
        ),
        (
            "unknown kind",
            json!({"kind": "dialup", "terms": {"name": "X", "price_minor": 1,
                "down_kbps": 1000, "up_kbps": 1000}}),
        ),
        (
            "unknown field",
            json!({"kind": "pppoe", "terms": {"name": "X", "price_minor": 1, "period_months": 1,
                "down_kbps": 1000, "up_kbps": 1000, "tenant_id": "x"}}),
        ),
    ] {
        let reply = call(&app, Method::POST, "/api/plans", &isp.admin, body).await;
        assert!(
            reply.status == StatusCode::BAD_REQUEST
                || reply.status == StatusCode::UNPROCESSABLE_ENTITY,
            "{label}: {:?} {:?}",
            reply.status,
            reply.body
        );
    }

    let name = unique("Fibre");
    let created = call(&app, Method::POST, "/api/plans", &isp.admin, monthly(&name)).await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    assert_eq!(created.body["revision"], 1);
    let id = created.body["id"].as_str().unwrap().to_string();

    // A live name is unique, case-insensitively.
    let duplicate = call(
        &app,
        Method::POST,
        "/api/plans",
        &isp.admin,
        monthly(&name.to_uppercase()),
    )
    .await;
    assert_eq!(duplicate.status, StatusCode::CONFLICT);

    let terms = json!({"name": name, "price_minor": 175000, "period_months": 1,
        "down_kbps": 8000, "up_kbps": 3000, "grace_days": 5});
    let stale = call(
        &app,
        Method::PATCH,
        &format!("/api/plans/{id}"),
        &isp.admin,
        json!({"revision": 7, "terms": terms}),
    )
    .await;
    assert_eq!(stale.status, StatusCode::CONFLICT);
    let updated = call(
        &app,
        Method::PATCH,
        &format!("/api/plans/{id}"),
        &isp.admin,
        json!({"revision": 1, "terms": terms}),
    )
    .await;
    assert_eq!(updated.status, StatusCode::OK, "{:?}", updated.body);
    assert_eq!(updated.body["revision"], 2);
    assert_eq!(updated.body["price_minor"], 175000);

    let retired = call(
        &app,
        Method::POST,
        &format!("/api/plans/{id}/retire"),
        &isp.admin,
        json!({"revision": 2}),
    )
    .await;
    assert_eq!(retired.status, StatusCode::OK);
    assert!(retired.body["retired_at"].is_string());
    let edit_retired = call(
        &app,
        Method::PATCH,
        &format!("/api/plans/{id}"),
        &isp.admin,
        json!({"revision": 3, "terms": terms}),
    )
    .await;
    // Retired rows are hidden from updates by row-level security, as with routers.
    assert_eq!(edit_retired.status, StatusCode::NOT_FOUND);
    // A retired plan keeps its record and frees its name.
    let reused = call(&app, Method::POST, "/api/plans", &isp.admin, monthly(&name)).await;
    assert_eq!(reused.status, StatusCode::CREATED, "{:?}", reused.body);
    let all = app.get("/api/plans", &isp.admin).await;
    assert_eq!(all.body.as_array().unwrap().len(), 2);

    // A hotspot plan, with a fair use limit.
    let hotspot = call(
        &app,
        Method::POST,
        "/api/plans",
        &isp.admin,
        json!({"kind": "hotspot", "terms": {"name": unique("Hour"), "price_minor": 2000,
            "duration_minutes": 60, "down_kbps": 4000, "up_kbps": 2000,
            "data_cap_mb": 500, "fup_down_kbps": 512, "fup_up_kbps": 256}}),
    )
    .await;
    assert_eq!(hotspot.status, StatusCode::CREATED, "{:?}", hotspot.body);
}

#[tokio::test]
async fn customers_have_checked_account_numbers_and_a_one_way_life_cycle() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;

    // Only owner and admin write; support and viewer read.
    let number = phone();
    let name = unique("Amina");
    let created = call(
        &app,
        Method::POST,
        "/api/customers",
        &isp.admin,
        customer(&name, &number),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    let id = created.body["id"].as_str().unwrap().to_string();
    let account = created.body["account_number"].as_str().unwrap().to_string();
    assert!(luhn_valid(&account), "{account}");
    assert_eq!(created.body["status"], "active");
    assert_eq!(created.body["phone"], format!("+254{}", &number[1..]));
    for cookie in [&isp.support, &isp.viewer] {
        let denied = call(
            &app,
            Method::POST,
            "/api/customers",
            cookie,
            customer("No", &phone()),
        )
        .await;
        assert_eq!(denied.status, StatusCode::FORBIDDEN);
        assert_eq!(
            app.get(&format!("/api/customers/{id}"), cookie)
                .await
                .status,
            StatusCode::OK
        );
    }

    // The same mobile number cannot belong to two live customers, in any format.
    let local = number.clone();
    let international = format!("+254 {}", &number[1..]);
    for form in [local, international] {
        let duplicate = call(
            &app,
            Method::POST,
            "/api/customers",
            &isp.admin,
            customer("Other", &form),
        )
        .await;
        assert_eq!(duplicate.status, StatusCode::CONFLICT, "{form}");
    }

    // Account numbers are distinct and valid.
    let mut accounts = vec![account.clone()];
    for _ in 0..4 {
        let next = call(
            &app,
            Method::POST,
            "/api/customers",
            &isp.owner,
            customer("Batch", &phone()),
        )
        .await;
        assert_eq!(next.status, StatusCode::CREATED, "{:?}", next.body);
        accounts.push(next.body["account_number"].as_str().unwrap().to_string());
    }
    assert!(accounts.iter().all(|a| luhn_valid(a)));
    let mut unique_accounts = accounts.clone();
    unique_accounts.sort();
    unique_accounts.dedup();
    assert_eq!(unique_accounts.len(), accounts.len());

    // Bad input is refused.
    for body in [
        customer("", &phone()),
        customer("Bad", "12"),
        json!({"name": "Bad", "phone": phone(), "email": "nope", "site": "", "notes": ""}),
        json!({"name": "Bad", "phone": phone(), "site": "", "notes": "", "tenant_id": "x"}),
    ] {
        let reply = call(&app, Method::POST, "/api/customers", &isp.admin, body).await;
        assert!(
            reply.status == StatusCode::BAD_REQUEST
                || reply.status == StatusCode::UNPROCESSABLE_ENTITY,
            "{:?}",
            reply.body
        );
    }

    // Search by name prefix, phone prefix, account number and status.
    let by_name = app
        .get(
            &format!("/api/customers?search={}", &name[..8]),
            &isp.support,
        )
        .await;
    assert_eq!(by_name.body.as_array().unwrap().len(), 1);
    let by_phone = app
        .get(
            &format!("/api/customers?search={}", &number[..9]),
            &isp.support,
        )
        .await;
    assert!(by_phone
        .body
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["id"] == id.as_str()));
    let by_account = app
        .get(&format!("/api/customers?search={account}"), &isp.support)
        .await;
    assert_eq!(by_account.body.as_array().unwrap().len(), 1);
    let wildcard = app.get("/api/customers?search=%25", &isp.support).await;
    assert_eq!(
        wildcard.body.as_array().unwrap().len(),
        0,
        "a % is matched literally"
    );
    let bad_status = app.get("/api/customers?status=gone", &isp.support).await;
    assert_eq!(bad_status.status, StatusCode::BAD_REQUEST);

    // Edit with the revision; a stale edit is refused.
    let stale = call(
        &app,
        Method::PATCH,
        &format!("/api/customers/{id}"),
        &isp.admin,
        json!({"revision": 9, "details": customer(&name, &number)}),
    )
    .await;
    assert_eq!(stale.status, StatusCode::CONFLICT);
    let edited = call(
        &app,
        Method::PATCH,
        &format!("/api/customers/{id}"),
        &isp.admin,
        json!({"revision": 1, "details": {"name": name, "phone": number, "email": "AMINA@Example.com",
            "site": "Kahawa", "notes": "gate code 1234"}}),
    )
    .await;
    assert_eq!(edited.status, StatusCode::OK, "{:?}", edited.body);
    assert_eq!(edited.body["email"], "amina@example.com");
    assert_eq!(edited.body["revision"], 2);

    // suspend -> reactivate -> close; wrong transitions are refused.
    let path = |action: &str| format!("/api/customers/{id}/{action}");
    let wrong = call(
        &app,
        Method::POST,
        &path("reactivate"),
        &isp.admin,
        json!({"revision": 2}),
    )
    .await;
    assert_eq!(wrong.status, StatusCode::CONFLICT);
    let suspended = call(
        &app,
        Method::POST,
        &path("suspend"),
        &isp.admin,
        json!({"revision": 2}),
    )
    .await;
    assert_eq!(suspended.body["status"], "suspended");
    let twice = call(
        &app,
        Method::POST,
        &path("suspend"),
        &isp.admin,
        json!({"revision": 3}),
    )
    .await;
    assert_eq!(twice.status, StatusCode::CONFLICT);
    let reactivated = call(
        &app,
        Method::POST,
        &path("reactivate"),
        &isp.admin,
        json!({"revision": 3}),
    )
    .await;
    assert_eq!(reactivated.body["status"], "active");
    let erase_live = call(
        &app,
        Method::POST,
        &path("erase"),
        &isp.admin,
        json!({"revision": 4}),
    )
    .await;
    assert_eq!(
        erase_live.status,
        StatusCode::CONFLICT,
        "only a closed customer can be erased"
    );
    let closed = call(
        &app,
        Method::POST,
        &path("close"),
        &isp.admin,
        json!({"revision": 4}),
    )
    .await;
    assert_eq!(closed.status, StatusCode::OK, "{:?}", closed.body);
    assert_eq!(closed.body["status"], "closed");
    assert!(closed.body["closed_at"].is_string());
    for action in ["suspend", "reactivate", "close"] {
        let reply = call(
            &app,
            Method::POST,
            &path(action),
            &isp.admin,
            json!({"revision": 5}),
        )
        .await;
        assert_eq!(reply.status, StatusCode::CONFLICT, "{action}");
    }
    let edit_closed = call(
        &app,
        Method::PATCH,
        &format!("/api/customers/{id}"),
        &isp.admin,
        json!({"revision": 5, "details": customer(&name, &number)}),
    )
    .await;
    assert_eq!(edit_closed.status, StatusCode::CONFLICT);

    // A closed customer frees the mobile number; erasing blanks the details.
    let reuse = call(
        &app,
        Method::POST,
        "/api/customers",
        &isp.admin,
        customer("New owner of number", &number),
    )
    .await;
    assert_eq!(reuse.status, StatusCode::CREATED, "{:?}", reuse.body);
    assert_ne!(
        reuse.body["account_number"],
        account.as_str(),
        "account numbers are never reused"
    );
    let erased = call(
        &app,
        Method::POST,
        &path("erase"),
        &isp.admin,
        json!({"revision": 5}),
    )
    .await;
    assert_eq!(erased.status, StatusCode::OK, "{:?}", erased.body);
    assert_eq!(erased.body["name"], "Erased customer");
    assert!(erased.body["phone"].is_null() && erased.body["email"].is_null());
    assert_eq!(erased.body["site"], "");
    assert_eq!(erased.body["notes"], "");
    assert_eq!(erased.body["account_number"], account.as_str());
    let again = call(
        &app,
        Method::POST,
        &path("erase"),
        &isp.admin,
        json!({"revision": 6}),
    )
    .await;
    // Erased rows are hidden from updates by row-level security.
    assert_eq!(again.status, StatusCode::NOT_FOUND);

    // Audit records every change and carries no personal details.
    // Read through the application role scoped to this ISP (the audit table
    // is visible only inside its own tenant).
    let owner_id: Uuid = app.get("/api/auth/me", &isp.owner).await.body["user_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            user_id: Some(owner_id),
            tenant_id: Some(isp.tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT action, details::text FROM isp.audit_log \
         WHERE tenant_id = $1 AND action LIKE 'customers.%'",
    )
    .bind(isp.tenant)
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let actions: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
    for expected in [
        "customers.create",
        "customers.update",
        "customers.suspend",
        "customers.reactivate",
        "customers.close",
        "customers.erase",
    ] {
        assert!(actions.contains(&expected), "missing audit for {expected}");
    }
    for (_, details) in &rows {
        for secret in [&number[1..], "amina", "Kahawa", "1234"] {
            assert!(
                !details.to_lowercase().contains(&secret.to_lowercase()),
                "{details}"
            );
        }
    }
}

#[tokio::test]
async fn one_isp_cannot_see_or_touch_another() {
    let Some(app) = common::setup().await else {
        return;
    };
    let a = isp(&app).await;
    let b = isp(&app).await;
    enable_services(&app, &a.admin).await;
    enable_services(&app, &b.admin).await;

    // The same plan name and mobile number are fine in different ISPs.
    let shared_name = unique("Shared");
    let shared_phone = phone();
    let plan_a = call(
        &app,
        Method::POST,
        "/api/plans",
        &a.admin,
        monthly(&shared_name),
    )
    .await;
    let plan_b = call(
        &app,
        Method::POST,
        "/api/plans",
        &b.admin,
        monthly(&shared_name),
    )
    .await;
    assert_eq!(plan_a.status, StatusCode::CREATED);
    assert_eq!(plan_b.status, StatusCode::CREATED);
    let customer_a = call(
        &app,
        Method::POST,
        "/api/customers",
        &a.admin,
        customer("A person", &shared_phone),
    )
    .await;
    let customer_b = call(
        &app,
        Method::POST,
        "/api/customers",
        &b.admin,
        customer("B person", &shared_phone),
    )
    .await;
    assert_eq!(
        customer_a.status,
        StatusCode::CREATED,
        "{:?}",
        customer_a.body
    );
    assert_eq!(
        customer_b.status,
        StatusCode::CREATED,
        "{:?}",
        customer_b.body
    );
    let id_b = customer_b.body["id"].as_str().unwrap();
    let plan_id_b = plan_b.body["id"].as_str().unwrap();

    // A cannot read, change or list B's records.
    assert_eq!(
        app.get(&format!("/api/customers/{id_b}"), &a.owner)
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    for action in ["suspend", "close"] {
        let reply = call(
            &app,
            Method::POST,
            &format!("/api/customers/{id_b}/{action}"),
            &a.admin,
            json!({"revision": 1}),
        )
        .await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{action}");
    }
    let edit = call(
        &app,
        Method::PATCH,
        &format!("/api/customers/{id_b}"),
        &a.admin,
        json!({"revision": 1, "details": customer("Hijack", &phone())}),
    )
    .await;
    assert_eq!(edit.status, StatusCode::NOT_FOUND);
    let retire = call(
        &app,
        Method::POST,
        &format!("/api/plans/{plan_id_b}/retire"),
        &a.admin,
        json!({"revision": 1}),
    )
    .await;
    assert_eq!(retire.status, StatusCode::NOT_FOUND);
    let list = app.get("/api/customers", &a.owner).await;
    assert!(list
        .body
        .as_array()
        .unwrap()
        .iter()
        .all(|c| c["id"] != id_b));
    let plans = app.get("/api/plans", &a.owner).await;
    assert!(plans
        .body
        .as_array()
        .unwrap()
        .iter()
        .all(|p| p["id"] != plan_id_b));
    // B is untouched.
    let b_view = app.get(&format!("/api/customers/{id_b}"), &b.owner).await;
    assert_eq!(b_view.body["status"], "active");
    assert_eq!(b_view.body["revision"], 1);

    // Without a tenant, the application role sees no rows at all and cannot
    // read the counters or rewrite protected columns.
    let none: i64 = sqlx::query_scalar("SELECT count(*) FROM isp.customers")
        .fetch_one(&app.app_pool)
        .await
        .unwrap();
    assert_eq!(none, 0);
    assert!(sqlx::query("SELECT * FROM isp.customer_account_counters")
        .fetch_all(&app.app_pool)
        .await
        .is_err());
    assert!(
        sqlx::query("UPDATE isp.customers SET account_number = '0000000'")
            .execute(&app.app_pool)
            .await
            .is_err()
    );
    // Another ISP's number cannot be issued from a tenant scope.
    let mut tx = db::begin_scoped(
        &app.app_pool,
        &Scope {
            tenant_id: Some(a.tenant),
            ..Scope::default()
        },
    )
    .await
    .unwrap();
    assert!(sqlx::query("SELECT isp.issue_account_number($1)")
        .bind(b.tenant)
        .execute(&mut *tx)
        .await
        .is_err());
}

#[tokio::test]
async fn the_database_enforces_the_rules_too() {
    let Some(app) = common::setup().await else {
        return;
    };
    let isp = isp(&app).await;
    let me = app.get("/api/auth/me", &isp.owner).await;
    let user: Uuid = me.body["user_id"].as_str().unwrap().parse().unwrap();
    let scope = Scope {
        user_id: Some(user),
        tenant_id: Some(isp.tenant),
        ..Scope::default()
    };

    // The check digit: the standard Luhn example 7992739871 has digit 3.
    let digit: i32 = sqlx::query_scalar("SELECT isp.luhn_check_digit('7992739871')")
        .fetch_one(&app.app_pool)
        .await
        .unwrap();
    assert_eq!(digit, 3);
    for (number, valid) in [
        ("0000000", true),
        ("0000001", false),
        ("123456", false),
        ("12345678", false),
    ] {
        let ok: bool = sqlx::query_scalar("SELECT isp.account_number_valid($1)")
            .bind(number)
            .fetch_one(&app.app_pool)
            .await
            .unwrap();
        assert_eq!(ok, valid, "{number}");
    }

    // Rows that break a rule are refused even when the API is bypassed.
    let bad_plans = [
        "'hotspot', 100, 1, 60, 1000, 1000, NULL, NULL, NULL",
        "'pppoe', 100, NULL, NULL, 1000, 1000, NULL, NULL, NULL",
        "'pppoe', 100, 1, NULL, 1000, 1000, NULL, 500, 500",
        "'pppoe', 100, 1, NULL, 1000, 1000, 10, 1000, 500",
        "'pppoe', -5, 1, NULL, 1000, 1000, NULL, NULL, NULL",
    ];
    for values in bad_plans {
        let mut tx = db::begin_scoped(&app.app_pool, &scope).await.unwrap();
        let sql = format!(
            "INSERT INTO isp.service_plans (tenant_id, id, name, kind, price_minor, period_months, \
             duration_minutes, down_kbps, up_kbps, data_cap_mb, fup_down_kbps, fup_up_kbps, created_by) \
             VALUES ($1, $2, 'Bad', {values}, $3)"
        );
        let result = sqlx::query(&sql)
            .bind(isp.tenant)
            .bind(Uuid::new_v4())
            .bind(user)
            .execute(&mut *tx)
            .await;
        assert!(result.is_err(), "accepted: {values}");
    }
    let mut tx = db::begin_scoped(&app.app_pool, &scope).await.unwrap();
    let result = sqlx::query(
        "INSERT INTO isp.customers (tenant_id, id, account_number, name, phone, created_by) \
         VALUES ($1, $2, '1234567', 'Bad number', '+254712345678', $3)",
    )
    .bind(isp.tenant)
    .bind(Uuid::new_v4())
    .bind(user)
    .execute(&mut *tx)
    .await;
    assert!(
        result.is_err(),
        "an account number with a wrong check digit was accepted"
    );
}
