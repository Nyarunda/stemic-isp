//! Which kind of address a request came in on. The platform admin, the support team and each ISP
//! have their own host name, and each kind of person may only sign in on their own.
//!
//! Switched on by setting `ADMIN_HOST` and/or `SUPPORT_HOST`. With neither set the API behaves as
//! before (one address for everyone), which is how local development works.
//!
//! The Host header is trusted because the API listens on a private address behind the web server,
//! which only forwards names it serves. A host that is not on the list is `Unknown`, never a guess.

use axum::http::{header, HeaderMap};
use uuid::Uuid;

use crate::error::ApiResult;
use crate::state::AppState;

/// The configured addresses.
#[derive(Clone, Debug, Default)]
pub struct HostPlan {
    pub admin: Option<String>,
    pub support: Option<String>,
    /// Domains under which ISP names are handed out, e.g. stemic.net, stemic.com, stemic.cloud.
    pub isp_base_domains: Vec<String>,
}

impl HostPlan {
    pub fn enforced(&self) -> bool {
        self.admin.is_some() || self.support.is_some()
    }

    pub fn from_env() -> Result<Self, &'static str> {
        let one = |name: &'static str| -> Result<Option<String>, &'static str> {
            match std::env::var(name) {
                Ok(v) if v.trim().is_empty() => Ok(None),
                Ok(v) => normalise(&v).map(Some).ok_or(name),
                Err(_) => Ok(None),
            }
        };
        let admin = one("ADMIN_HOST")?;
        let support = one("SUPPORT_HOST")?;
        let mut isp_base_domains = Vec::new();
        for part in std::env::var("ISP_BASE_DOMAINS")
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|p| !p.is_empty())
        {
            isp_base_domains.push(normalise(part).ok_or("ISP_BASE_DOMAINS")?);
        }
        if admin.is_some() && admin == support {
            return Err("SUPPORT_HOST");
        }
        Ok(Self {
            admin,
            support,
            isp_base_domains,
        })
    }
}

/// A host name as stored: lower case, no port, letters, digits, dots and hyphens, at least one dot.
pub fn normalise(raw: &str) -> Option<String> {
    let host = raw.trim().trim_end_matches('.').to_ascii_lowercase();
    let host = host.split(':').next().unwrap_or("").to_string();
    let ok = host.len() <= 253
        && host.contains('.')
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        });
    ok.then_some(host)
}

/// Names an ISP may not take as its own address.
const RESERVED: [&str; 12] = [
    "admin", "support", "app", "www", "api", "mail", "radius", "portal", "login", "status",
    "staging", "dev",
];

/// One ISP name for use in front of a base domain.
pub fn valid_label(label: &str) -> bool {
    (2..=40).contains(&label.len())
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !RESERVED.contains(&label)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Surface {
    /// Host checking is off (local development).
    Open,
    Admin,
    Support,
    Isp {
        tenant_id: Uuid,
        slug: String,
        name: String,
    },
    /// Checking is on and this host is not one of ours.
    Unknown,
}

pub fn request_host(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .and_then(normalise)
}

pub async fn surface(state: &AppState, headers: &HeaderMap) -> ApiResult<Surface> {
    let plan = &state.config.hosts;
    if !plan.enforced() {
        return Ok(Surface::Open);
    }
    let Some(host) = request_host(headers) else {
        return Ok(Surface::Unknown);
    };
    if plan.admin.as_deref() == Some(host.as_str()) {
        return Ok(Surface::Admin);
    }
    if plan.support.as_deref() == Some(host.as_str()) {
        return Ok(Surface::Support);
    }
    let mut tx = crate::db::begin_scoped(&state.pool, &crate::db::Scope::system_worker()).await?;
    let found: Option<(Uuid, String, String)> =
        sqlx::query_as("SELECT tenant_id, slug, display_name FROM isp.tenant_for_host($1)")
            .bind(&host)
            .fetch_optional(&mut *tx)
            .await?;
    tx.rollback().await?;
    Ok(match found {
        Some((tenant_id, slug, name)) => Surface::Isp {
            tenant_id,
            slug,
            name,
        },
        None => Surface::Unknown,
    })
}

/// Is this a name Stemic serves: the admin or support address, or an ISP address on file?
/// Used by the web server to decide whether it may ask for a certificate for that name.
pub async fn is_ours(state: &AppState, raw: &str) -> ApiResult<bool> {
    let plan = &state.config.hosts;
    if !plan.enforced() {
        return Ok(false);
    }
    let Some(host) = normalise(raw) else {
        return Ok(false);
    };
    if plan.admin.as_deref() == Some(host.as_str())
        || plan.support.as_deref() == Some(host.as_str())
    {
        return Ok(true);
    }
    let mut tx = crate::db::begin_scoped(&state.pool, &crate::db::Scope::system_worker()).await?;
    let found: Option<Uuid> = sqlx::query_scalar("SELECT tenant_id FROM isp.tenant_for_host($1)")
        .bind(&host)
        .fetch_optional(&mut *tx)
        .await?;
    tx.rollback().await?;
    Ok(found.is_some())
}

/// May this person sign in on this kind of address?
/// Platform staff use the admin and support addresses only; ISP staff use their own ISP's address only.
pub fn may_sign_in(surface: &Surface, platform_staff: bool, member_of: &[Uuid]) -> bool {
    match surface {
        Surface::Open => true,
        Surface::Admin | Surface::Support => platform_staff,
        Surface::Isp { tenant_id, .. } => !platform_staff && member_of.contains(tenant_id),
        Surface::Unknown => false,
    }
}

/// The address an ISP's own people and customers should be given: its own domain if it has one,
/// otherwise its Stemic name. `None` when addresses are not switched on or none has been handed
/// out, so callers fall back to the main address.
pub async fn public_origin(state: &AppState, tenant_id: Uuid) -> Option<String> {
    if !state.config.hosts.enforced() {
        return None;
    }
    let mut tx = crate::db::begin_scoped(&state.pool, &crate::db::Scope::system_worker())
        .await
        .ok()?;
    let host: Option<String> = sqlx::query_scalar(
        "SELECT host FROM isp.tenant_hosts WHERE tenant_id = $1 \
         ORDER BY (kind = 'custom') DESC, created_at, host LIMIT 1",
    )
    .bind(tenant_id)
    .fetch_optional(&mut *tx)
    .await
    .ok()?;
    tx.commit().await.ok()?;
    host.map(|h| format!("https://{h}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_names_are_normalised_and_checked() {
        assert_eq!(
            normalise("OxyWiFi.Stemic.NET:443").as_deref(),
            Some("oxywifi.stemic.net")
        );
        assert_eq!(normalise("stemic.net.").as_deref(), Some("stemic.net"));
        for bad in [
            "localhost",
            "a b.net",
            "-x.net",
            "x..net",
            "evil.net/path",
            "",
        ] {
            assert!(normalise(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn labels_cannot_take_reserved_names() {
        assert!(valid_label("oxywifi"));
        assert!(valid_label("net-2"));
        for bad in [
            "admin",
            "support",
            "www",
            "a",
            "-x",
            "x-",
            "Ox",
            "a.b",
            "has space",
        ] {
            assert!(!valid_label(bad), "{bad}");
        }
    }

    #[test]
    fn each_person_signs_in_only_on_their_own_address() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let isp = |t| Surface::Isp {
            tenant_id: t,
            slug: "x".into(),
            name: "X".into(),
        };
        assert!(may_sign_in(&Surface::Admin, true, &[]));
        assert!(may_sign_in(&Surface::Support, true, &[]));
        assert!(!may_sign_in(&Surface::Admin, false, &[a]));
        assert!(may_sign_in(&isp(a), false, &[a]));
        assert!(!may_sign_in(&isp(a), false, &[b]));
        assert!(!may_sign_in(&isp(a), true, &[a]));
        assert!(!may_sign_in(&Surface::Unknown, true, &[a]));
        assert!(may_sign_in(&Surface::Open, false, &[]));
    }
}
