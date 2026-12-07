//! Concurrent journal requests: duplicates and reversals that arrive at the
//! same moment must resolve to one entry, never a conflict or a double post.
#![allow(clippy::unwrap_used)]

mod common;

use axum::http::StatusCode;
use isp_api::db::{begin_scoped, Scope};
use isp_api::journal::{self, NewEntry, NewLine};
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
async fn concurrent_reversals_with_different_memos_reverse_once() {
    let Some(app) = common::setup().await else {
        return;
    };
    let platform = app.platform_session().await;
    let (tenant, owner) = app.create_isp(&platform).await;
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

    for round in 0..20 {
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
        let original: Uuid = posted.body["entry_id"].as_str().unwrap().parse().unwrap();
        let path = format!("/api/journal/entries/{original}/reverse");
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

        // Deterministic regression: model a writer that already passed the
        // reverse() pre-check, then lost to the reverses_entry_id constraint.
        // A different key forces the other unique constraint to be the arbiter.
        // The old targeted ON CONFLICT raises 23505 here even without timing.
        let mut tx = begin_scoped(
            &app.app_pool,
            &Scope {
                tenant_id: Some(tenant),
                ..Scope::default()
            },
        )
        .await
        .unwrap();
        let loser = NewEntry {
            idempotency_key: format!("reversal:alternate:{original}"),
            currency: "KES".into(),
            memo: "late writer".into(),
            lines: vec![
                NewLine {
                    account_id: cash.parse().unwrap(),
                    debit_minor: 0,
                    credit_minor: 100,
                },
                NewLine {
                    account_id: income.parse().unwrap(),
                    debit_minor: 100,
                    credit_minor: 0,
                },
            ],
        };
        let result = journal::post(&mut tx, tenant, None, &loser, Some(original))
            .await
            .unwrap();
        assert!(!result.created);
        assert!(ids.contains(&result.entry_id.to_string()));

        // The same transaction must remain usable; verify exactly one
        // reversal row, two sealed lines and one transactional outbox event.
        let reversals: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM isp.journal_entries WHERE tenant_id = $1 AND reverses_entry_id = $2",
        )
        .bind(tenant)
        .bind(original)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(reversals, 1);
        let lines: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM isp.journal_lines WHERE tenant_id = $1 AND entry_id = $2",
        )
        .bind(tenant)
        .bind(result.entry_id)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(lines, 2);
        let events: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM isp.outbox_events WHERE tenant_id = $1 \
             AND topic = 'journal.entry_posted' AND payload->>'entry_id' = $2",
        )
        .bind(tenant)
        .bind(result.entry_id.to_string())
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(events, 1);
        tx.commit().await.unwrap();
    }
}
