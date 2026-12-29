//! The platform team roster: shifts, leave and the weekly on-call plan. Platform staff only.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::{Method, StatusCode};
use common::{unique, TestApp};
use serde_json::{json, Value};

// Named so they sort first: the roster is capped, and a shared test database holds many platform staff.
async fn add_staff(app: &TestApp, admin: &str, permissions: &[&str]) -> String {
    let created = app
        .post(
            "/api/platform/staff",
            Some(admin),
            json!({ "username": unique("team").replace('-', "."), "display_name": "Aa Team Member",
                    "permissions": permissions }),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    created.body["staff"]["id"].as_str().unwrap().to_string()
}

fn member<'a>(team: &'a Value, id: &str) -> &'a Value {
    team["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["user_id"] == id)
        .unwrap()
}

#[tokio::test]
async fn the_platform_team_roster_tracks_shifts_leave_and_cover() {
    let Some(app) = common::setup().await else {
        return;
    };
    let admin = app.platform_session().await;
    let first = add_staff(&app, &admin, &["platform.tenants.read"]).await;
    let second = add_staff(&app, &admin, &["platform.tenants.read"]).await;

    let team = app.get("/api/platform/team", &admin).await;
    assert_eq!(team.status, StatusCode::OK, "{:?}", team.body);
    assert_eq!(team.body["schedule"].as_array().unwrap().len(), 7);
    // New staff start on the day shift, not on leave.
    assert_eq!(member(&team.body, &first)["shift"], "day");
    assert_ne!(member(&team.body, &first)["status"], "leave");

    // Change a shift and title.
    let changed = app
        .call(
            Method::PUT,
            &format!("/api/platform/team/members/{first}"),
            Some(&admin),
            Some(json!({ "shift": "night", "title": "Technical Support" })),
        )
        .await;
    assert_eq!(changed.status, StatusCode::OK, "{:?}", changed.body);
    assert_eq!(member(&changed.body, &first)["shift"], "night");
    assert_eq!(member(&changed.body, &first)["title"], "Technical Support");
    let bad_shift = app
        .call(
            Method::PUT,
            &format!("/api/platform/team/members/{first}"),
            Some(&admin),
            Some(json!({ "shift": "weekend" })),
        )
        .await;
    assert_eq!(bad_shift.status, StatusCode::BAD_REQUEST);

    // Leave: shows as leave, can be ended; a past end date is refused.
    let leave = app
        .post(
            &format!("/api/platform/team/members/{first}/leave"),
            Some(&admin),
            json!({ "until": null, "note": "Annual leave" }),
        )
        .await;
    assert_eq!(leave.status, StatusCode::OK, "{:?}", leave.body);
    assert_eq!(member(&leave.body, &first)["status"], "leave");
    assert_eq!(member(&leave.body, &first)["leave_note"], "Annual leave");
    let past = app
        .post(
            &format!("/api/platform/team/members/{first}/leave"),
            Some(&admin),
            json!({ "until": "2020-01-01" }),
        )
        .await;
    assert_eq!(past.status, StatusCode::BAD_REQUEST, "{:?}", past.body);
    let ended = app
        .call(
            Method::DELETE,
            &format!("/api/platform/team/members/{first}/leave"),
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(ended.status, StatusCode::OK, "{:?}", ended.body);
    assert_ne!(member(&ended.body, &first)["status"], "leave");

    // The weekly plan: who is off, who takes the calls. Someone cannot forward to themselves.
    let day = ended.body["today"].as_i64().unwrap();
    let plan = app
        .call(
            Method::PUT,
            &format!("/api/platform/team/schedule/{day}"),
            Some(&admin),
            Some(json!({ "off_user_id": first, "forward_to_user_id": second,
                         "cover_user_id": second, "notes": "Back tomorrow" })),
        )
        .await;
    assert_eq!(plan.status, StatusCode::OK, "{:?}", plan.body);
    assert_eq!(member(&plan.body, &first)["status"], "off_today");
    let today = &plan.body["schedule"][day as usize];
    assert_eq!(today["forward_to_user_id"], second);
    assert_eq!(today["notes"], "Back tomorrow");
    let to_self = app
        .call(
            Method::PUT,
            &format!("/api/platform/team/schedule/{day}"),
            Some(&admin),
            Some(json!({ "off_user_id": first, "forward_to_user_id": first })),
        )
        .await;
    assert_eq!(to_self.status, StatusCode::BAD_REQUEST);
    let out_of_range = app
        .call(
            Method::PUT,
            "/api/platform/team/schedule/7",
            Some(&admin),
            Some(json!({})),
        )
        .await;
    assert_eq!(out_of_range.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn only_platform_staff_can_see_it_and_only_managers_change_it() {
    let Some(app) = common::setup().await else {
        return;
    };
    let admin = app.platform_session().await;
    let (_, owner_email) = app.create_isp(&admin).await;
    let owner = app.owner_session(&owner_email).await;
    // An ISP's own owner is not on the platform team.
    assert_eq!(
        app.get("/api/platform/team", &owner).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.call(
            Method::PUT,
            "/api/platform/team/schedule/1",
            Some(&owner),
            Some(json!({}))
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.call(Method::GET, "/api/platform/team", None, None)
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
}
