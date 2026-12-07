//! Posting to the financial journal.
//!
//! One call posts one entry: the entry row, all its lines and an outbox
//! event, inside the caller's transaction. The database guarantees the rest
//! (migration 0005): debits equal credits at COMMIT, rows are immutable, an
//! idempotency key posts only once per ISP, and lines cannot reference
//! another ISP's entry or account.

use isp_domain::{validate_journal, JournalError, JournalLine, Side};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::error::{ApiError, ApiResult};
use crate::outbox;

pub const MAX_LINES: usize = 500;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct NewLine {
    pub account_id: Uuid,
    #[serde(default)]
    pub debit_minor: i64,
    #[serde(default)]
    pub credit_minor: i64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct NewEntry {
    pub idempotency_key: String,
    #[serde(default = "default_currency")]
    pub currency: String,
    #[serde(default)]
    pub memo: String,
    pub lines: Vec<NewLine>,
}

fn default_currency() -> String {
    "KES".into()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Posted {
    pub entry_id: Uuid,
    /// False when the idempotency key had already been posted: the existing
    /// entry is returned and nothing new is written.
    pub created: bool,
}

fn validate(entry: &NewEntry) -> ApiResult<()> {
    let key_len = entry.idempotency_key.len();
    if key_len == 0 || key_len > 200 {
        return Err(ApiError::BadRequest(
            "idempotency_key must be 1 to 200 characters".into(),
        ));
    }
    if entry.currency.len() != 3 || !entry.currency.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(ApiError::BadRequest(
            "currency must be a 3-letter ISO code, e.g. KES".into(),
        ));
    }
    if entry.memo.chars().count() > 500 {
        return Err(ApiError::BadRequest(
            "memo must be at most 500 characters".into(),
        ));
    }
    if entry.lines.len() > MAX_LINES {
        return Err(ApiError::BadRequest(format!(
            "an entry may have at most {MAX_LINES} lines"
        )));
    }
    let mut domain_lines = Vec::with_capacity(entry.lines.len());
    for line in &entry.lines {
        let domain_line = match (line.debit_minor, line.credit_minor) {
            (debit, 0) if debit > 0 => JournalLine {
                side: Side::Debit,
                minor_units: debit,
            },
            (0, credit) if credit > 0 => JournalLine {
                side: Side::Credit,
                minor_units: credit,
            },
            _ => {
                return Err(ApiError::BadRequest(
                    "each line needs exactly one positive amount: a debit or a credit".into(),
                ))
            }
        };
        domain_lines.push(domain_line);
    }
    validate_journal(&domain_lines).map_err(|error| {
        ApiError::BadRequest(
            match error {
                JournalError::TooFewLines => "an entry needs at least two lines",
                JournalError::NonPositiveAmount => "amounts must be positive",
                JournalError::Unbalanced => "debits must equal credits",
            }
            .into(),
        )
    })
}

fn fingerprint(entry: &NewEntry, reverses: Option<Uuid>) -> ApiResult<Vec<u8>> {
    let canonical = serde_json::to_vec(&(&entry.currency, &entry.memo, reverses, &entry.lines))
        .map_err(|e| ApiError::Internal(format!("journal fingerprint: {e}")))?;
    Ok(Sha256::digest(canonical).to_vec())
}

fn checked_total(entry: &NewEntry) -> ApiResult<i64> {
    entry.lines.iter().try_fold(0_i64, |total, line| {
        total.checked_add(line.debit_minor).ok_or_else(|| {
            ApiError::BadRequest("journal total exceeds supported minor-unit range".into())
        })
    })
}

/// Posts `entry` for `tenant_id`. The connection must already carry that
/// tenant's scope (`db::begin_scoped`). Commit the transaction to publish.
pub async fn post(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    actor: Option<Uuid>,
    entry: &NewEntry,
    reverses: Option<Uuid>,
) -> ApiResult<Posted> {
    validate(entry)?;
    if reverses.is_none() && entry.idempotency_key.starts_with("reversal:") {
        return Err(ApiError::BadRequest(
            "reserved journal key namespace".into(),
        ));
    }
    let total_minor = checked_total(entry)?;
    let request_fingerprint = fingerprint(entry, reverses)?;
    let entry_id = Uuid::new_v4();
    // Reversals have two unique constraints: their idempotency key and
    // the original entry they reverse. Targeting just one can raise 23505
    // on the other during a race, aborting the transaction. Handle either
    // conflict without an exception, then resolve the actual winner below.
    let inserted: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO isp.journal_entries (tenant_id, id, idempotency_key, currency, memo, reverses_entry_id, posted_by, request_fingerprint) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
         ON CONFLICT DO NOTHING RETURNING id",
    )
    .bind(tenant_id)
    .bind(entry_id)
    .bind(&entry.idempotency_key)
    .bind(&entry.currency)
    .bind(&entry.memo)
    .bind(reverses)
    .bind(actor)
    .bind(&request_fingerprint)
    .fetch_optional(&mut *conn)
    .await?;

    if inserted.is_none() {
        if let Some(original_id) = reverses {
            // A separate statement sees the committed winner at READ COMMITTED.
            // Reversal retries are keyed by the original, not the caller's memo.
            return match existing_reversal(conn, tenant_id, original_id).await? {
                Some(reversal_id) => Ok(Posted {
                    entry_id: reversal_id,
                    created: false,
                }),
                None => Err(ApiError::Conflict(
                    "reversal key conflicts with another journal entry".into(),
                )),
            };
        }

        type ExistingEntry = (Uuid, Option<Vec<u8>>, String, String, Option<Uuid>);
        let existing_row: Option<ExistingEntry> = sqlx::query_as(
            "SELECT id, request_fingerprint, currency, memo, reverses_entry_id \
             FROM isp.journal_entries WHERE tenant_id = $1 AND idempotency_key = $2",
        )
        .bind(tenant_id)
        .bind(&entry.idempotency_key)
        .fetch_optional(&mut *conn)
        .await?;
        let Some((existing, stored, currency, memo, existing_reverses)) = existing_row else {
            return Err(ApiError::Conflict(
                "journal entry conflicts with another record".into(),
            ));
        };
        let matches = if let Some(stored) = stored {
            stored == request_fingerprint
        } else {
            let old_lines: Vec<(Uuid, i64, i64)> = sqlx::query_as(
                "SELECT account_id, debit_minor, credit_minor FROM isp.journal_lines \
                 WHERE tenant_id = $1 AND entry_id = $2 ORDER BY line_no",
            )
            .bind(tenant_id)
            .bind(existing)
            .fetch_all(&mut *conn)
            .await?;
            currency.trim() == entry.currency
                && memo == entry.memo
                && existing_reverses == reverses
                && old_lines.len() == entry.lines.len()
                && old_lines
                    .iter()
                    .zip(&entry.lines)
                    .all(|((id, debit, credit), line)| {
                        *id == line.account_id
                            && *debit == line.debit_minor
                            && *credit == line.credit_minor
                    })
        };
        if !matches {
            return Err(ApiError::Conflict(
                "journal key already used for different details".into(),
            ));
        }
        return Ok(Posted {
            entry_id: existing,
            created: false,
        });
    }

    // All lines in one statement: no per-line round trips.
    let count = entry.lines.len();
    let mut line_numbers = Vec::with_capacity(count);
    let mut accounts = Vec::with_capacity(count);
    let mut debits = Vec::with_capacity(count);
    let mut credits = Vec::with_capacity(count);
    for (index, line) in entry.lines.iter().enumerate() {
        line_numbers.push(
            i16::try_from(index + 1).map_err(|_| ApiError::BadRequest("too many lines".into()))?,
        );
        accounts.push(line.account_id);
        debits.push(line.debit_minor);
        credits.push(line.credit_minor);
    }
    sqlx::query(
        "INSERT INTO isp.journal_lines (tenant_id, entry_id, line_no, account_id, debit_minor, credit_minor) \
         SELECT $1, $2, l.line_no, l.account_id, l.debit_minor, l.credit_minor \
         FROM UNNEST($3::smallint[], $4::uuid[], $5::bigint[], $6::bigint[]) AS l(line_no, account_id, debit_minor, credit_minor)",
    )
    .bind(tenant_id)
    .bind(entry_id)
    .bind(&line_numbers)
    .bind(&accounts)
    .bind(&debits)
    .bind(&credits)
    .execute(&mut *conn)
    .await?;

    outbox::enqueue(
        conn,
        Some(tenant_id),
        "journal.entry_posted",
        json!({
            "entry_id": entry_id,
            "idempotency_key": entry.idempotency_key,
            "currency": entry.currency,
            "reverses_entry_id": reverses,
            "total_minor": total_minor,
        }),
    )
    .await?;
    Ok(Posted {
        entry_id,
        created: true,
    })
}

/// Posts the mirror image of `entry_id` (debits and credits swapped).
/// Idempotent: reversing the same entry again returns the first reversal.
/// A reversal itself cannot be reversed.
pub async fn reverse(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    actor: Option<Uuid>,
    entry_id: Uuid,
    memo: Option<String>,
) -> ApiResult<Posted> {
    let original: Option<(String, Option<Uuid>)> = sqlx::query_as(
        "SELECT currency, reverses_entry_id FROM isp.journal_entries WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant_id)
    .bind(entry_id)
    .fetch_optional(&mut *conn)
    .await?;
    let (currency, reverses_entry_id) = original.ok_or(ApiError::NotFound)?;
    if reverses_entry_id.is_some() {
        return Err(ApiError::BadRequest(
            "a reversal cannot itself be reversed; post a new entry".into(),
        ));
    }
    // Idempotent by entry, not by request details: a retry with a different
    // memo returns the reversal that already exists instead of a conflict.
    if let Some(reversal_id) = existing_reversal(conn, tenant_id, entry_id).await? {
        return Ok(Posted {
            entry_id: reversal_id,
            created: false,
        });
    }
    let lines: Vec<(Uuid, i64, i64)> = sqlx::query_as(
        "SELECT account_id, debit_minor, credit_minor FROM isp.journal_lines \
         WHERE tenant_id = $1 AND entry_id = $2 ORDER BY line_no",
    )
    .bind(tenant_id)
    .bind(entry_id)
    .fetch_all(&mut *conn)
    .await?;
    let reversal = NewEntry {
        idempotency_key: format!("reversal:{entry_id}"),
        currency: currency.trim().to_string(),
        memo: memo.unwrap_or_else(|| format!("Reversal of {entry_id}")),
        lines: lines
            .into_iter()
            .map(|(account_id, debit_minor, credit_minor)| NewLine {
                account_id,
                debit_minor: credit_minor,
                credit_minor: debit_minor,
            })
            .collect(),
    };
    post(conn, tenant_id, actor, &reversal, Some(entry_id)).await
}

async fn existing_reversal(
    conn: &mut PgConnection,
    tenant_id: Uuid,
    entry_id: Uuid,
) -> ApiResult<Option<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT id FROM isp.journal_entries WHERE tenant_id = $1 AND reverses_entry_id = $2",
    )
    .bind(tenant_id)
    .bind(entry_id)
    .fetch_optional(&mut *conn)
    .await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(lines: Vec<(i64, i64)>) -> NewEntry {
        NewEntry {
            idempotency_key: "k".into(),
            currency: "KES".into(),
            memo: String::new(),
            lines: lines
                .into_iter()
                .map(|(debit_minor, credit_minor)| NewLine {
                    account_id: Uuid::nil(),
                    debit_minor,
                    credit_minor,
                })
                .collect(),
        }
    }

    #[test]
    fn balanced_entry_is_valid() {
        assert!(validate(&entry(vec![(5000, 0), (0, 4000), (0, 1000)])).is_ok());
    }

    #[test]
    fn line_with_both_sides_is_rejected() {
        assert!(validate(&entry(vec![(5000, 5000), (0, 5000)])).is_err());
    }

    #[test]
    fn unbalanced_and_negative_are_rejected() {
        assert!(validate(&entry(vec![(5000, 0), (0, 4999)])).is_err());
        assert!(validate(&entry(vec![(-5, 0), (0, -5)])).is_err());
        assert!(validate(&entry(vec![(1, 0)])).is_err());
    }

    #[test]
    fn currency_and_key_are_checked() {
        let mut e = entry(vec![(1, 0), (0, 1)]);
        e.currency = "kes".into();
        assert!(validate(&e).is_err());
        let mut e = entry(vec![(1, 0), (0, 1)]);
        e.idempotency_key = String::new();
        assert!(validate(&e).is_err());
    }
}
