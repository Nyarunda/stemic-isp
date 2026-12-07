//! Append-only audit records. The table rejects UPDATE, DELETE and TRUNCATE
//! (migration 0004), and RLS limits each ISP to its own rows.
//!
//! Never put passwords, tokens, MFA codes or secret values in `details`.

use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Success,
    Denied,
    Failure,
}

impl Outcome {
    fn as_str(self) -> &'static str {
        match self {
            Outcome::Success => "success",
            Outcome::Denied => "denied",
            Outcome::Failure => "failure",
        }
    }
}

#[derive(Debug)]
pub struct AuditEvent<'a> {
    pub tenant_id: Option<Uuid>,
    pub actor_user_id: Option<Uuid>,
    pub acting_as_platform: bool,
    pub action: &'a str,
    pub outcome: Outcome,
    pub target_type: Option<&'a str>,
    pub target_id: Option<String>,
    pub ip: Option<&'a str>,
    pub details: Value,
}

impl<'a> AuditEvent<'a> {
    pub fn new(action: &'a str, outcome: Outcome) -> Self {
        Self {
            tenant_id: None,
            actor_user_id: None,
            acting_as_platform: false,
            action,
            outcome,
            target_type: None,
            target_id: None,
            ip: None,
            details: Value::Object(serde_json::Map::new()),
        }
    }

    pub fn tenant(mut self, tenant_id: Uuid) -> Self {
        self.tenant_id = Some(tenant_id);
        self
    }

    pub fn actor(mut self, user_id: Uuid) -> Self {
        self.actor_user_id = Some(user_id);
        self
    }

    pub fn platform(mut self) -> Self {
        self.acting_as_platform = true;
        self
    }

    pub fn target(mut self, kind: &'a str, id: impl ToString) -> Self {
        self.target_type = Some(kind);
        self.target_id = Some(id.to_string());
        self
    }

    pub fn ip(mut self, ip: Option<&'a str>) -> Self {
        self.ip = ip;
        self
    }

    pub fn details(mut self, details: Value) -> Self {
        self.details = details;
        self
    }
}

pub async fn record(conn: &mut PgConnection, event: &AuditEvent<'_>) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO isp.audit_log \
             (tenant_id, actor_user_id, acting_as_platform, action, outcome, target_type, target_id, ip, details) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8::inet, $9)",
    )
    .bind(event.tenant_id)
    .bind(event.actor_user_id)
    .bind(event.acting_as_platform)
    .bind(event.action)
    .bind(event.outcome.as_str())
    .bind(event.target_type)
    .bind(event.target_id.as_deref())
    .bind(event.ip)
    .bind(&event.details)
    .execute(conn)
    .await?;
    Ok(())
}
