//! Concurrent journal requests: duplicates and reversals that arrive at the
//! same moment must resolve to one entry, never a conflict or a double post.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::StatusCode;
use serde_json::json;

#[tokio::test]
async fn concurrent_reversals_with_different_memos_reverse_once() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (_tenant, owner) = app.create_isp(&platform).await;
    let cookie = app.owner_session(&owner).await;
    let account = |code: &str, kind: &str| json!({ "code": code, "name": code, "kind": kind });
    let cash = app
        .post("/api/accounts", Some(&cookie), account("1000", "asset"))
        .await;
    let income = app
        .post("/api/accounts", Some(&cookie), account("4000", "income"))
        .await;
    let (cash, income) = (
        cash.body["id"].as_str().unwrap().to_string(),
        income.body["id"].as_str().unwrap().to_string(),
    );

    for round in 0..5 {
        let posted = app
            .post(
                "/api/journal/entries",
                Some(&cookie),
                json!({ "idempotency_key": format!("race-{round}"), "lines": [
                    { "account_id": cash, "debit_minor": 100 },
                    { "account_id": income, "credit_minor": 100 }
                ]}),
            )
            .await;
        assert_eq!(posted.status, StatusCode::CREATED, "{:?}", posted.body);
        let path = format!(
            "/api/journal/entries/{}/reverse",
            posted.body["entry_id"].as_str().unwrap()
        );
        let reverse = |memo: &'static str| app.post(&path, Some(&cookie), json!({ "memo": memo }));
        let (a, b, c, d) = tokio::join!(reverse("a"), reverse("b"), reverse("c"), reverse("d"));
        let replies = [a, b, c, d];
        let created = replies
            .iter()
            .filter(|r| r.status == StatusCode::CREATED)
            .count();
        assert_eq!(created, 1, "round {round}: exactly one reversal is created");
        let ids: std::collections::HashSet<_> = replies
            .iter()
            .map(|r| {
                assert!(
                    r.status == StatusCode::CREATED || r.status == StatusCode::OK,
                    "round {round}: {} {:?}",
                    r.status,
                    r.body
                );
                r.body["entry_id"].as_str().unwrap().to_string()
            })
            .collect();
        assert_eq!(
            ids.len(),
            1,
            "round {round}: every caller gets the same reversal"
        );
    }
}
