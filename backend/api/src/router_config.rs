//! A RouterOS configuration the owner can read and, after review, paste in
//! themselves. This only builds text. Nothing here connects to a router, runs
//! a command or changes anything, and the shared secret is never included:
//! the owner types it in on the router.

use uuid::Uuid;

/// What the generated text needs to know.
pub struct Preview<'a> {
    pub tenant: Uuid,
    pub router: Uuid,
    pub router_name: &'a str,
    /// Where FreeRADIUS listens, as the router reaches it. Empty = left as a placeholder.
    pub radius_address: &'a str,
}

fn safe(text: &str) -> String {
    // Names go inside a comment; drop anything that could end the line or the string.
    text.chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.'))
        .take(60)
        .collect()
}

fn address(raw: &str) -> String {
    // Only a plain IPv4 address or host name is accepted; anything else stays a placeholder.
    let ok = !raw.is_empty()
        && raw.len() <= 253
        && raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'));
    if ok {
        raw.to_string()
    } else {
        "<RADIUS_SERVER_ADDRESS>".to_string()
    }
}

/// The NAS identifier the router must send. Authorization checks it against the routers table.
pub fn nas_identifier(tenant: Uuid, router: Uuid) -> String {
    format!("stemic-{tenant}-{router}")
}

pub fn render(p: &Preview) -> String {
    let nas = nas_identifier(p.tenant, p.router);
    let addr = address(p.radius_address);
    format!(
        "# Stemic ISP: RADIUS settings for router \"{name}\" (PREVIEW ONLY)\n\
         # Nothing has been applied. Read it, then paste it yourself on a router you have\n\
         # backed up (/system backup save). Replace every <PLACEHOLDER>. The shared secret\n\
         # is NOT included: type the same long random secret you put in FreeRADIUS clients.\n\
         #\n\
         # 1. Tell the router where RADIUS is and how it must identify itself.\n\
         /radius add service=hotspot,ppp address={addr} secret=<SHARED_SECRET> \\\n\
             authentication-port=1812 accounting-port=1813 timeout=3s comment=\"stemic\"\n\
         /system identity set name=\"{nas}\"\n\
         # 2. Hotspot: ask RADIUS, account for usage, and re-check every hour.\n\
         /ip hotspot profile set [find default=yes] use-radius=yes radius-accounting=yes \\\n\
             nas-port-type=wireless-802.11 radius-interim-update=5m login-by=http-pap,mac-cookie\n\
         # 3. PPPoE (monthly customers): check RADIUS and keep the usage counters.\n\
         /ppp aaa set use-radius=yes accounting=yes interim-update=5m\n\
         # 4. After applying, check the router reaches the server before testing a customer:\n\
         #    /radius monitor 0   (requests should rise, timeouts should stay at 0)\n\
         #\n\
         # The identity above is what the platform uses to know which ISP and router a\n\
         # request is from. A router with any other identity is refused.\n",
        name = safe(p.router_name),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preview(addr: &str) -> String {
        render(&Preview {
            tenant: Uuid::nil(),
            router: Uuid::nil(),
            router_name: "Main \"site\"\n/system reset-configuration",
            radius_address: addr,
        })
    }

    #[test]
    fn carries_the_identity_and_never_a_secret() {
        let text = preview("10.0.0.5");
        assert!(text.contains(
            "stemic-00000000-0000-0000-0000-000000000000-00000000-0000-0000-0000-000000000000"
        ));
        assert!(text.contains("address=10.0.0.5"));
        assert!(text.contains("<SHARED_SECRET>"));
    }

    #[test]
    fn hostile_input_cannot_inject_a_command() {
        let text = preview("1.2.3.4 secret=x\n/system reset-configuration");
        assert!(text.contains("<RADIUS_SERVER_ADDRESS>"));
        // The name's quotes and newline are gone, so it stays inside the comment line.
        assert!(!text.lines().any(|l| l.starts_with("/system reset")));
    }
}
