//! Expires unredeemed vouchers whose batch has passed its expiry and moves their
//! face value from deferred revenue (2400) to breakage income (4950), once per
//! batch. Safe to run often and from several instances: the voucher update is the
//! lock, a voucher can only expire once, and the journal key is per batch.

use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::audit::{self, AuditEvent, Outcome};
use crate::db::{begin_scoped, Scope};
use crate::error::{ApiError, ApiResult};
use crate::journal::{self, NewEntry, NewLine};
use crate::state::AppState;

const BATCHES_PER_PASS: i64 = 50;

/// One bounded pass. Returns how many batches were expired.
pub async fn expire_due(state: &AppState) -> ApiResult<usize> {
    let mut tx = begin_scoped(&state.pool, &Scope::system_worker()).await?;
    let due: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT b.tenant_id, b.id FROM isp.voucher_batches b \
          WHERE b.expires_at < clock_timestamp() \
            AND EXISTS (SELECT 1 FROM isp.vouchers v WHERE v.tenant_id = b.tenant_id \
                          AND v.batch_id = b.id AND v.state = 'issued') \
          ORDER BY b.expires_at, b.id LIMIT $1",
    )
    .bind(BATCHES_PER_PASS)
    .fetch_all(&mut *tx)
    .await?;
    tx.rollback().await?;
    let mut expired = 0;
    for (tenant, batch) in due {
        match expire_batch(state, tenant, batch).await {
            Ok(true) => expired += 1,
            Ok(false) => {}
            Err(error) => tracing::warn!(%error, %batch, "voucher expiry failed"),
        }
    }
    Ok(expired)
}

async fn expire_batch(state: &AppState, tenant: Uuid, batch: Uuid) -> ApiResult<bool> {
    let mut tx = begin_scoped(
        &state.pool,
        &Scope {
            tenant_id: Some(tenant),
            system_worker: true,
            ..Scope::default()
        },
    )
    .await?;
    let face: Option<i64> = sqlx::query_scalar(
        "SELECT face_minor FROM isp.voucher_batches \
          WHERE tenant_id = $1 AND id = $2 AND expires_at < clock_timestamp()",
    )
    .bind(tenant)
    .bind(batch)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(face) = face else {
        return Ok(false);
    };
    let count = sqlx::query(
        "UPDATE isp.vouchers SET state = 'expired' \
          WHERE tenant_id = $1 AND batch_id = $2 AND state = 'issued'",
    )
    .bind(tenant)
    .bind(batch)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if count == 0 {
        return Ok(false);
    }
    let amount = face
        .checked_mul(i64::try_from(count).map_err(|_| ApiError::Internal("count".into()))?)
        .ok_or_else(|| ApiError::Internal("amount".into()))?;
    let accounts = accounts(&mut tx, tenant).await?;
    journal::post(
        &mut tx,
        tenant,
        None,
        &NewEntry {
            idempotency_key: format!("voucher-expiry:{batch}"),
            currency: "KES".into(),
            memo: "Unredeemed vouchers expired".into(),
            lines: vec![
                NewLine {
                    account_id: accounts.0,
                    debit_minor: amount,
                    credit_minor: 0,
                },
                NewLine {
                    account_id: accounts.1,
                    debit_minor: 0,
                    credit_minor: amount,
                },
            ],
        },
        None,
    )
    .await?;
    audit::record(
        &mut tx,
        &AuditEvent::new("vouchers.batch_expired", Outcome::Success)
            .tenant(tenant)
            .target("voucher_batch", batch)
            .details(json!({ "vouchers": count, "breakage_minor": amount })),
    )
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// (2400 deferred voucher revenue, 4950 breakage income)
async fn accounts(conn: &mut PgConnection, tenant: Uuid) -> ApiResult<(Uuid, Uuid)> {
    let rows: Vec<(String, Uuid)> = sqlx::query_as(
        "SELECT code, id FROM isp.accounts WHERE tenant_id = $1 AND code IN ('2400', '4950')",
    )
    .bind(tenant)
    .fetch_all(&mut *conn)
    .await?;
    let find = |code: &str| {
        rows.iter()
            .find(|(c, _)| c == code)
            .map(|(_, id)| *id)
            .ok_or_else(|| ApiError::Internal("the ISP's accounts are missing".into()))
    };
    Ok((find("2400")?, find("4950")?))
}
