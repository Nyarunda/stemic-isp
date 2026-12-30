//! Outage compensation: a preview before any money moves, a guard against the group changing, every credit an
//! ordinary wallet adjustment, all-or-nothing, safe to retry, capped, and never across ISPs.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::StatusCode;
use common::{unique, PASSWORD};
use serde_json::{json, Value};
use uuid::Uuid;

fn phone() -> String {
    format!("0{}", 700_000_000 + Uuid::new_v4().as_u128() % 99_999_999)
}

async fn customer(app: &common::TestApp, cookie: &str, name: &str, site: &str) -> String {
    let made = app
        .post(
            "/api/customers",
            Some(cookie),
            json!({"name": name, "phone": phone(), "email": null, "site": site, "notes": ""}),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    made.body["id"].as_str().unwrap().to_string()
}

async fn balance(app: &common::TestApp, cookie: &str, customer: &str) -> i64 {
    let r = app
        .get(&format!("/api/customers/{customer}/wallet"), cookie)
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    r.body["balance_minor"].as_i64().unwrap()
}

fn site(name: &str) -> Value {
    json!({"kind": "site", "site": name})
}

#[tokio::test]
async fn a_site_is_previewed_then_credited_once_with_every_credit_a_wallet_adjustment() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (_, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let place = unique("Ruaka");
    let a = customer(&app, &owner, "Achieng", &place).await;
    let b = customer(&app, &owner, "Brian", &place.to_uppercase()).await;
    let elsewhere = customer(&app, &owner, "Cheche", "Thika").await;

    // Preview changes nothing and shows who is covered (site match ignores case).
    let preview = app
        .post(
            "/api/compensations/preview",
            Some(&owner),
            json!({"scope": site(&place), "amount_minor": 5000}),
        )
        .await;
    assert_eq!(preview.status, StatusCode::OK, "{:?}", preview.body);
    assert_eq!(preview.body["count"], 2);
    assert_eq!(preview.body["total_minor"], 10_000);
    assert_eq!(preview.body["sample"].as_array().unwrap().len(), 2);
    assert!(!preview.body.to_string().contains("phone"));
    assert_eq!(balance(&app, &owner, &a).await, 0);

    let key = unique("compkey-");
    let body = json!({"scope": site(&place), "amount_minor": 5000, "reason": "Fibre cut on Monday",
                      "expected_count": 2, "idempotency_key": key});
    let done = app
        .post("/api/compensations", Some(&owner), body.clone())
        .await;
    assert_eq!(done.status, StatusCode::CREATED, "{:?}", done.body);
    assert_eq!(done.body["customers_count"], 2);
    assert_eq!(done.body["total_minor"], 10_000);
    assert_eq!(balance(&app, &owner, &a).await, 5000);
    assert_eq!(balance(&app, &owner, &b).await, 5000);
    assert_eq!(balance(&app, &owner, &elsewhere).await, 0);

    // The wallet history shows an ordinary adjustment with the reason.
    let moves = app
        .get(&format!("/api/customers/{a}/wallet/movements"), &owner)
        .await;
    assert_eq!(moves.body.as_array().unwrap().len(), 1);
    assert_eq!(moves.body[0]["kind"], "adjustment");

    // Sending it again is safe: same answer, nobody is paid twice.
    let again = app.post("/api/compensations", Some(&owner), body).await;
    assert_eq!(again.status, StatusCode::OK, "{:?}", again.body);
    assert_eq!(again.body["id"], done.body["id"]);
    assert_eq!(balance(&app, &owner, &a).await, 5000);
    // The same key for something different is refused.
    let clash = app
        .post(
            "/api/compensations",
            Some(&owner),
            json!({"scope": site(&place), "amount_minor": 9000, "reason": "Fibre cut on Monday",
                   "expected_count": 2, "idempotency_key": key}),
        )
        .await;
    assert_eq!(clash.status, StatusCode::CONFLICT);

    let list = app.get("/api/compensations", &owner).await;
    assert_eq!(list.status, StatusCode::OK);
    assert_eq!(list.body.as_array().unwrap().len(), 1);
    assert_eq!(list.body[0]["scope_value"], place);
}

#[tokio::test]
async fn checks_refuse_a_changed_group_bad_amounts_and_other_scopes_and_change_nothing() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (_, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let place = unique("Juja");
    let a = customer(&app, &owner, "Achieng", &place).await;
    let apply = |body: Value| app.post("/api/compensations", Some(&owner), body);

    // The group changed since the preview.
    let stale = apply(
        json!({"scope": site(&place), "amount_minor": 100, "reason": "Outage",
        "expected_count": 3, "idempotency_key": unique("compkey-")}),
    )
    .await;
    assert_eq!(stale.status, StatusCode::CONFLICT, "{:?}", stale.body);

    for (body, why) in [
        (
            json!({"scope": site(&place), "amount_minor": 0, "reason": "Outage", "expected_count": 1}),
            "zero amount",
        ),
        (
            json!({"scope": site(&place), "amount_minor": -5, "reason": "Outage", "expected_count": 1}),
            "negative",
        ),
        (
            json!({"scope": site(&place), "amount_minor": 100, "reason": "no", "expected_count": 1}),
            "short reason",
        ),
        (
            json!({"scope": site("Nowhere"), "amount_minor": 100, "reason": "Outage", "expected_count": 1}),
            "empty group",
        ),
        (
            json!({"scope": {"kind": "everyone"}, "amount_minor": 100, "reason": "Outage", "expected_count": 1}),
            "bad scope",
        ),
        (
            json!({"scope": {"kind": "plan", "plan_id": Uuid::new_v4()}, "amount_minor": 100, "reason": "Outage", "expected_count": 1}),
            "unknown plan",
        ),
        (
            json!({"scope": {"kind": "customers", "customer_ids": []}, "amount_minor": 100, "reason": "Outage", "expected_count": 0}),
            "no customers",
        ),
        (
            json!({"scope": site(&place), "amount_minor": 10_000_001, "reason": "Outage", "expected_count": 1}),
            "over the total cap",
        ),
    ] {
        let mut body = body;
        body["idempotency_key"] = json!(unique("compkey-"));
        let r = apply(body).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{why}: {:?}", r.body);
    }
    // Short or missing keys are refused.
    let r = apply(
        json!({"scope": site(&place), "amount_minor": 100, "reason": "Outage",
        "expected_count": 1, "idempotency_key": "x"}),
    )
    .await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert_eq!(balance(&app, &owner, &a).await, 0);

    // A hand-picked list works, and a closed or unknown id is simply not covered.
    let picked = apply(json!({"scope": {"kind": "customers", "customer_ids": [a, Uuid::new_v4().to_string()]},
        "amount_minor": 250, "reason": "Apology", "expected_count": 1, "idempotency_key": unique("compkey-")})).await;
    assert_eq!(picked.status, StatusCode::CREATED, "{:?}", picked.body);
    assert_eq!(balance(&app, &owner, &a).await, 250);
}

#[tokio::test]
async fn it_is_all_or_nothing_needs_the_wallet_permission_and_stays_in_the_isp() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (_, owner_email) = app.create_isp(&platform).await;
    let owner = app.owner_session(&owner_email).await;
    let (_, other_email) = app.create_isp(&platform).await;
    let other = app.owner_session(&other_email).await;
    let place = unique("Kiambu");
    let a = customer(&app, &owner, "Achieng", &place).await;
    let body = |key: &str| {
        json!({"scope": site(&place), "amount_minor": 700, "reason": "Outage",
               "expected_count": 1, "idempotency_key": key})
    };

    // Staff above their finance limit are stopped, and nothing is left half done.
    let admin_email = format!("{}@isp.test", unique("admin"));
    app.invite_member(&owner, &admin_email, "admin").await;
    let admin = app.login(&admin_email, PASSWORD).await.cookie().unwrap();
    let over = app
        .post(
            "/api/compensations",
            Some(&admin),
            body(&unique("compkey-")),
        )
        .await;
    assert!(
        over.status == StatusCode::BAD_REQUEST || over.status == StatusCode::FORBIDDEN,
        "{:?}",
        over.body
    );
    assert_eq!(balance(&app, &owner, &a).await, 0);
    assert!(app
        .get("/api/compensations", &owner)
        .await
        .body
        .as_array()
        .unwrap()
        .is_empty());

    // Support cannot compensate or preview; they can see the history.
    let support_email = format!("{}@isp.test", unique("support"));
    app.invite_member(&owner, &support_email, "support").await;
    let support = app.login(&support_email, PASSWORD).await.cookie().unwrap();
    let denied = app
        .post(
            "/api/compensations",
            Some(&support),
            body(&unique("compkey-")),
        )
        .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    let denied = app
        .post(
            "/api/compensations/preview",
            Some(&support),
            json!({"scope": site(&place), "amount_minor": 700}),
        )
        .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    assert_eq!(
        app.get("/api/compensations", &support).await.status,
        StatusCode::OK
    );

    // Another ISP's customers are never reached, even with the same site name.
    let none = app
        .post(
            "/api/compensations/preview",
            Some(&other),
            json!({"scope": site(&place), "amount_minor": 700}),
        )
        .await;
    assert_eq!(none.status, StatusCode::BAD_REQUEST);
    assert!(app
        .get("/api/compensations", &other)
        .await
        .body
        .as_array()
        .unwrap()
        .is_empty());
}
