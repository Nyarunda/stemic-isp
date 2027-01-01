//! A RouterOS setup script for a brand-new hotspot, as text for the ISP to read and paste themselves. It is built
//! from the same typed pieces the repair feature uses, so the two cannot drift apart. This only builds text: it
//! connects to nothing and runs nothing, and it never contains a password or secret.
//! Attribute names come from the RouterOS documentation and are checked on a spare router before anyone relies on them.

use crate::hotspot_ops::{HotspotOp, Spec};
use crate::hotspot_plan::Wanted;
use crate::write::Name;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ScriptError {
    #[error("a name is not valid")]
    BadName,
}

fn name(value: &str) -> Result<Name, ScriptError> {
    Name::parse(value).map_err(|_| ScriptError::BadName)
}

/// `/ip/pool/add` becomes `/ip pool add`.
fn command_path(path: &str) -> String {
    let words: Vec<&str> = path.split('/').filter(|w| !w.is_empty()).collect();
    format!("/{}", words.join(" "))
}

/// Values are already validated (names, addresses, the fixed tags), but they are quoted when they hold anything else
/// than letters, digits and `. _ - : / ,`, so no value can ever end a line or a string.
fn value(v: &str) -> String {
    if !v.is_empty()
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ':' | '/' | ','))
    {
        return v.to_string();
    }
    let clean: String = v
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '"' | '\\' | '$'))
        .collect();
    format!("\"{clean}\"")
}

fn line(spec: &Spec) -> String {
    let mut out = command_path(spec.path);
    for (k, v) in &spec.attrs {
        out.push(' ');
        out.push_str(k);
        out.push('=');
        out.push_str(&value(v));
    }
    out
}

/// The script for a new hotspot on `wanted.interface`.
pub fn hotspot_script(wanted: &Wanted) -> Result<String, ScriptError> {
    let interface = name(&wanted.interface)?;
    let server = name(&wanted.server)?;
    let profile = name(&wanted.profile)?;
    let pool = name(&wanted.pool)?;
    let dhcp = name(&format!("{}-dhcp", wanted.server))?;
    let ops = [
        HotspotOp::AddPool {
            name: pool.clone(),
            first: wanted.pool_first,
            last: wanted.pool_last,
        },
        HotspotOp::AddProfile {
            name: profile.clone(),
            pool: pool.clone(),
        },
        HotspotOp::AddAddress {
            interface: interface.clone(),
            network: wanted.network,
            gateway: wanted.gateway,
        },
        HotspotOp::AddDhcpNetwork {
            network: wanted.network,
            gateway: wanted.gateway,
        },
        HotspotOp::AddDhcpServer {
            name: dhcp,
            interface: interface.clone(),
            pool: pool.clone(),
        },
        HotspotOp::AddHotspotServer {
            name: server,
            interface,
            profile: profile.clone(),
            pool,
        },
        HotspotOp::AddNat {
            network: wanted.network,
        },
    ];
    let lines: Vec<String> = ops.iter().map(|op| line(&op.spec())).collect();
    let mut s = String::new();
    s.push_str(
        "# Stemic ISP: hotspot setup script (TEXT ONLY, nothing has been applied)\n\
         # Read every line, then paste it yourself on a router you have backed up first:\n\
         #     /system backup save name=before-stemic-hotspot\n\
         # This builds a NEW hotspot. If a hotspot already exists on this router, do not paste it: use\n\
         # Repair hotspot in Stemic instead, which only adds what is missing. An `add` for something that\n\
         # already exists stops with an error and changes nothing further.\n\
         # Before pasting: the range below must not overlap any other network on this router, and the interface\n\
         # must not be the one you use to reach the router.\n\
         # No password or secret is in this file. Attribute names are from the RouterOS documentation;\n\
         # test on a spare router first.\n\n",
    );
    s.push_str("# 1. Guest address pool\n");
    s.push_str(&lines[0]);
    s.push_str("\n# 2. Hotspot profile: ask RADIUS, account for usage\n");
    s.push_str(&lines[1]);
    s.push('\n');
    s.push_str(&format!(
        "/ip hotspot profile set [find name={}] use-radius=yes radius-accounting=yes \\\n    nas-port-type=wireless-802.11 radius-interim-update=5m login-by=http-pap,mac-cookie\n",
        value(profile.as_str())
    ));
    s.push_str(
        "# 3. The router's own address on the hotspot interface, DHCP network and DHCP server\n",
    );
    s.push_str(&lines[2]);
    s.push('\n');
    s.push_str(&lines[3]);
    s.push('\n');
    s.push_str(&lines[4]);
    s.push_str("\n# 4. The hotspot server\n");
    s.push_str(&lines[5]);
    s.push_str("\n# 5. Let guests reach the internet (NAT)\n");
    s.push_str(&lines[6]);
    s.push_str(
        "\n# 6. Finish: tell Stemic's RADIUS where to find this router. Use the RADIUS preview on the router page\n\
         #    for the /radius and /system identity lines (they need your shared secret, which Stemic never holds here).\n\
         # 7. Check from a phone on this WiFi that the login page opens and a test voucher works.\n",
    );
    Ok(s)
}

/// Which maintenance script to write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Maintenance {
    /// Save a backup and an export on the router before any change.
    Backup,
    /// Close the services Stemic does not use and limit API-SSL to one network.
    HardenServices,
    /// Restart the router. Everyone connected is disconnected for a few minutes.
    Reboot,
}

/// A private or shared network such as `100.96.0.0/16`, written back in a fixed form so nothing else can pass through.
fn private_network(text: &str) -> Result<String, ScriptError> {
    use std::net::Ipv4Addr;
    let (ip, prefix) = text.trim().split_once('/').ok_or(ScriptError::BadName)?;
    let ip: Ipv4Addr = ip.parse().map_err(|_| ScriptError::BadName)?;
    let prefix: u8 = prefix.parse().map_err(|_| ScriptError::BadName)?;
    let o = ip.octets();
    let private = o[0] == 10
        || (o[0] == 172 && (16..=31).contains(&o[1]))
        || (o[0] == 192 && o[1] == 168)
        || (o[0] == 100 && (64..=127).contains(&o[1]));
    if !private || !(8..=32).contains(&prefix) {
        return Err(ScriptError::BadName);
    }
    crate::hotspot_plan::Cidr::parse(&format!("{ip}/{prefix}"))
        .map_err(|_| ScriptError::BadName)?;
    Ok(format!("{ip}/{prefix}"))
}

/// Text for the ISP to read and paste. Builds text only: connects to nothing, runs nothing, holds no secret.
/// `allowed_from` is only used by `HardenServices` and is required there.
pub fn maintenance_script(
    kind: Maintenance,
    allowed_from: Option<&str>,
) -> Result<String, ScriptError> {
    let mut s = String::from(
        "# Stemic ISP: router maintenance script (TEXT ONLY, nothing has been applied)\n\
         # Read every line, then paste it yourself. No password or secret is in this file.\n\
         # Attribute names are from the RouterOS documentation; test on a spare router first.\n\n",
    );
    match kind {
        Maintenance::Backup => s.push_str(
            "# Save a backup and a readable export on the router. Download both from Files before you change anything.\n\
             /system backup save name=before-stemic\n\
             /export file=before-stemic\n",
        ),
        Maintenance::HardenServices => {
            let network = private_network(allowed_from.ok_or(ScriptError::BadName)?)?;
            s.push_str(&format!(
                "# Close the management services Stemic does not use, and let API-SSL answer only {network}.\n\
                 # Do this from a session that does NOT depend on telnet, ftp, www or plain api, and turn on Safe Mode first\n\
                 # (Ctrl+X in a terminal) so a mistake undoes itself if you lose the connection.\n\
                 # Winbox and ssh are left as they are so you cannot lock yourself out; limit them yourself once sure.\n\
                 /ip service set telnet disabled=yes\n\
                 /ip service set ftp disabled=yes\n\
                 /ip service set www disabled=yes\n\
                 /ip service set api disabled=yes\n\
                 /ip service set api-ssl disabled=no address={network}\n"
            ));
        }
        Maintenance::Reboot => s.push_str(
            "# RESTART. Every connected customer is disconnected for a few minutes. Do it outside busy hours, after a backup.\n\
             /system reboot\n",
        ),
    }
    Ok(s)
}

/// Which half of bringing a router under Stemic's management.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// Create the router's own tunnel key and show its public half. The private key never leaves the router.
    Prepare,
    /// After the public key is registered in Stemic: tunnel address, the server as a peer, and a read-only API login.
    Connect,
}

/// The management-access script. Holds no secret: the router makes its own tunnel key, the server's public key and
/// address are left for you to fill in (the line fails if they are not), and the API password is typed on the router.
pub fn management_script(
    stage: Stage,
    tunnel_ip: Option<std::net::Ipv4Addr>,
    api_port: u16,
) -> Result<String, ScriptError> {
    let mut s = String::from(
        "# Stemic ISP: management access script (TEXT ONLY, nothing has been applied)\n\
         # Read every line, then paste it yourself, after a backup:  /system backup save name=before-stemic\n\
         # No password or private key is in this file. Attribute names are from the RouterOS documentation;\n\
         # test on a spare router first.\n\n",
    );
    match stage {
        Stage::Prepare => s.push_str(
            "# Step 1 of 2. Make this router's own tunnel key and print the PUBLIC key.\n\
             # Register that public key on the router page in Stemic. Never share the private key.\n\
             /interface wireguard add name=stemic-wg listen-port=13231 mtu=1420\n\
             :put [/interface wireguard get stemic-wg public-key]\n",
        ),
        Stage::Connect => {
            let ip = tunnel_ip.ok_or(ScriptError::BadName)?;
            let o = ip.octets();
            if o[0] != 100 || o[1] != 96 {
                return Err(ScriptError::BadName);
            }
            s.push_str(&format!(
                "# Step 2 of 2. Run Step 1 first and register the public key in Stemic, which gave this router {ip}.\n\
                 # Replace REPLACE_SERVER_PUBLIC_KEY and REPLACE_SERVER_ADDRESS with the values for your Stemic server,\n\
                 # then paste. Until you replace them the peer line fails, which is deliberate.\n\
                 /ip address add address={ip}/32 interface=stemic-wg comment=stemic\n\
                 /interface wireguard peers add interface=stemic-wg public-key=REPLACE_SERVER_PUBLIC_KEY endpoint-address=REPLACE_SERVER_ADDRESS endpoint-port=51820 allowed-address=100.96.0.1/32 persistent-keepalive=25s comment=stemic\n\
                 # The router needs a route to the server through the tunnel, or its replies leave by the internet and are lost.\n\
                 # Without this line the server answers the handshake but a ping or the secure API times out.\n\
                 /ip route add dst-address=100.96.0.1/32 gateway=stemic-wg comment=stemic\n\
                 # The read-only login stemic-api and its group come from the certificate step, with a password you type\n\
                 # yourself. Nothing is created here, so no login can be left with an empty password.\n\
                 # Let only the tunnel reach API-SSL, and accept it above any drop rule you already have.\n\
                 /ip service set api-ssl disabled=no port={api_port} address=100.96.0.1/32\n\
                 /ip firewall filter add chain=input src-address=100.96.0.1 protocol=tcp dst-port={api_port} action=accept place-before=0 comment=stemic\n\
                 # Check: /interface wireguard peers print   (a recent handshake means the tunnel is up)\n"
            ));
        }
    }
    Ok(s)
}

/// The API certificate and the secure API service, as text to paste. The router makes the certificate and keeps its
/// private key; Stemic only ever learns the fingerprint, which you copy from the last command's output.
pub fn certificate_script(api_port: u16, allowed_from: &str) -> Result<String, ScriptError> {
    let network = private_network(allowed_from)?;
    Ok(format!(
        "# Stemic ISP: API certificate, read-only group and secure API (TEXT ONLY, nothing has been applied)\n\
         # Read every line, then paste it yourself, one line at a time, after a backup:  /system backup save name=before-stemic\n\
         # The router makes both certificates and keeps their private keys. Nothing secret is in this file.\n\
         # RouterOS 7.25 will not sign a server certificate without an authority, so a small local one is made first.\n\
         /certificate add name=stemic-ca common-name=stemic-ca days-valid=3650 key-usage=key-cert-sign,crl-sign\n\
         /certificate sign stemic-ca\n\
         /certificate add name=stemic-api common-name=stemic-api days-valid=3650 key-usage=digital-signature,key-encipherment,tls-server\n\
         /certificate sign stemic-api ca=stemic-ca\n\
         # Check: /certificate print where name~\"stemic\"   (stemic-ca shows K, A and T; stemic-api shows K and I)\n\
         /user group add name=stemic-read policy=read,api\n\
         # The login is made by you, with your own password typed in the same command, so it is never created empty.\n\
         # Type this line yourself and add the password argument with your own value at the end:\n\
         #   /user add name=stemic-api group=stemic-read address=100.96.0.1/32\n\
         /ip service set api-ssl certificate=stemic-api disabled=no port={api_port} address={network}\n\
         # Read the fingerprint of stemic-api (not stemic-ca). Copy the 64 letters and digits after fingerprint= into Stemic.\n\
         /certificate print detail where name=stemic-api\n\
         # Check: /ip service print where name=api-ssl   (not disabled, the certificate is stemic-api)\n"
    ))
}

/// Where a speed profile lives on the router.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateKind {
    /// A PPPoE customer profile.
    Pppoe,
    /// A hotspot user profile.
    Hotspot,
}

/// A speed profile for one plan, as text. The router reads `rate-limit` as upload/download from the customer's side.
/// RADIUS sends the same limits per customer; this profile is only the default on the router.
pub fn rate_profile_script(
    kind: RateKind,
    profile: &str,
    down_kbps: u32,
    up_kbps: u32,
) -> Result<String, ScriptError> {
    let profile = name(profile)?;
    if down_kbps == 0 || up_kbps == 0 {
        return Err(ScriptError::BadName);
    }
    let mut s = String::from(
        "# Stemic ISP: speed profile (TEXT ONLY, nothing has been applied)\n\
         # Read every line, then paste it yourself. No password or secret is in this file.\n",
    );
    match kind {
        RateKind::Pppoe => s.push_str(&format!(
            "/ppp profile add name={} rate-limit={up_kbps}k/{down_kbps}k\n\
             # PPPoE server: the interface below must be the customer-facing one on YOUR router. The line fails until you\n\
             # replace REPLACE_CUSTOMER_INTERFACE, which is deliberate. Customers must use PAP so RADIUS can check them.\n\
             /interface pppoe-server server add service-name=stemic interface=REPLACE_CUSTOMER_INTERFACE default-profile={} authentication=pap disabled=no\n",
            profile.as_str(),
            profile.as_str()
        )),
        RateKind::Hotspot => s.push_str(&format!(
            "/ip hotspot user profile add name={} rate-limit={up_kbps}k/{down_kbps}k\n",
            profile.as_str()
        )),
    }
    Ok(s)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::hotspot_plan::Cidr;

    fn wanted() -> Wanted {
        Wanted {
            interface: "bridge-hs".into(),
            server: "hs1".into(),
            profile: "hs-profile".into(),
            pool: "hs-pool".into(),
            network: Cidr::parse("10.5.50.0/24").unwrap(),
            gateway: "10.5.50.1".parse().unwrap(),
            pool_first: "10.5.50.10".parse().unwrap(),
            pool_last: "10.5.50.250".parse().unwrap(),
        }
    }

    #[test]
    fn has_every_piece_in_order_and_the_warnings() {
        let text = hotspot_script(&wanted()).unwrap();
        let order = [
            "/ip pool add name=hs-pool ranges=10.5.50.10-10.5.50.250",
            "/ip hotspot user profile add name=hs-profile address-pool=hs-pool",
            "use-radius=yes",
            "/ip address add address=10.5.50.1/24 interface=bridge-hs",
            "/ip dhcp-server network add address=10.5.50.0/24 gateway=10.5.50.1",
            "/ip dhcp-server add name=hs1-dhcp interface=bridge-hs address-pool=hs-pool",
            "/ip hotspot add name=hs1 interface=bridge-hs profile=hs-profile address-pool=hs-pool",
            "/ip firewall nat add chain=srcnat action=masquerade src-address=10.5.50.0/24",
        ];
        let mut at = 0;
        for needle in order {
            let found = text[at..]
                .find(needle)
                .unwrap_or_else(|| panic!("missing or out of order: {needle}"));
            at += found;
        }
        assert!(text.contains("system backup save") && text.contains("Repair hotspot"));
    }

    #[test]
    fn is_text_only_and_holds_no_secret() {
        let text = hotspot_script(&wanted()).unwrap();
        let lower = text.to_lowercase();
        for word in ["password=", "secret=", "token", "key="] {
            assert!(!lower.contains(word), "{word}");
        }
        // Every non-comment line is a RouterOS path command or a continuation of one.
        for l in text
            .lines()
            .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
        {
            assert!(l.starts_with('/') || l.starts_with("    "), "{l}");
        }
    }

    #[test]
    fn maintenance_scripts_are_text_only_and_validate_the_network() {
        let backup = maintenance_script(Maintenance::Backup, None).unwrap();
        assert!(backup.contains("/system backup save name=before-stemic"));
        let reboot = maintenance_script(Maintenance::Reboot, None).unwrap();
        assert!(reboot.contains("/system reboot") && reboot.contains("disconnected"));
        let hard = maintenance_script(Maintenance::HardenServices, Some("100.96.0.0/16")).unwrap();
        assert!(hard.contains("/ip service set api-ssl disabled=no address=100.96.0.0/16"));
        assert!(hard.contains("Safe Mode"));
        for text in [&backup, &reboot, &hard] {
            let lower = text.to_lowercase();
            for word in ["password=", "secret=", "token", "key="] {
                assert!(!lower.contains(word), "{word}");
            }
            for l in text
                .lines()
                .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
            {
                assert!(l.starts_with('/'), "{l}");
            }
        }
        // The network is required, must be private, and cannot carry anything else.
        for bad in [
            None,
            Some("8.8.8.0/24"),
            Some("0.0.0.0/0"),
            Some("10.0.0.0/7"),
            Some("10.0.0.1/24"),
            Some("10.0.0.0/24\n/system reset-configuration"),
            Some("10.0.0.0/24; /user remove admin"),
        ] {
            assert!(
                maintenance_script(Maintenance::HardenServices, bad).is_err(),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn management_script_holds_no_secret_and_checks_the_tunnel_address() {
        let one = management_script(Stage::Prepare, None, 8729).unwrap();
        assert!(
            one.contains("/interface wireguard add name=stemic-wg")
                && one.contains("get stemic-wg public-key")
        );
        let two =
            management_script(Stage::Connect, Some("100.96.0.7".parse().unwrap()), 8729).unwrap();
        assert!(two.contains("/ip address add address=100.96.0.7/32 interface=stemic-wg"));
        assert!(
            two.contains("REPLACE_SERVER_PUBLIC_KEY")
                && two.contains("dst-port=8729")
                && two.contains("address=100.96.0.1/32")
                && two.contains("/ip route add dst-address=100.96.0.1/32 gateway=stemic-wg")
        );
        for text in [&one, &two] {
            assert!(!text.contains("/user add") && !text.contains("policy=read,api,test"));
            let lower = text.to_lowercase();
            for word in ["password=", "secret=", "token", "private-key"] {
                assert!(!lower.contains(word), "{word}");
            }
            for l in text
                .lines()
                .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
            {
                assert!(l.starts_with('/') || l.starts_with(":put "), "{l}");
            }
        }
        assert!(management_script(Stage::Connect, None, 8729).is_err());
        assert!(
            management_script(Stage::Connect, Some("10.0.0.5".parse().unwrap()), 8729).is_err()
        );
    }

    #[test]
    fn a_bad_name_cannot_inject_a_command() {
        for bad in [
            "a b",
            "x\n/system reset-configuration",
            "q\"; /user remove",
            "$(x)",
            "",
        ] {
            let mut w = wanted();
            w.pool = bad.into();
            assert_eq!(hotspot_script(&w), Err(ScriptError::BadName), "{bad:?}");
            let mut w = wanted();
            w.server = bad.into();
            assert_eq!(hotspot_script(&w), Err(ScriptError::BadName), "{bad:?}");
        }
    }

    #[test]
    fn certificate_script_keeps_the_key_on_the_router_and_reads_the_fingerprint() {
        let text = certificate_script(8729, "100.96.0.1/32").unwrap();
        assert!(text.contains("/certificate sign stemic-ca"));
        assert!(text.contains("/certificate sign stemic-api ca=stemic-ca"));
        assert!(text.contains("/user group add name=stemic-read policy=read,api\n"));
        assert!(text.contains(
            "api-ssl certificate=stemic-api disabled=no port=8729 address=100.96.0.1/32"
        ));
        assert!(text.contains("/certificate print detail where name=stemic-api"));
        // The login is only described in a comment, so pasting the text can never create one with an empty password.
        for l in text.lines().filter(|l| !l.starts_with('#')) {
            assert!(!l.contains("/user add"), "{l}");
        }
        let lower = text.to_lowercase();
        assert!(!lower.contains("private-key") && !lower.contains("password="));
        assert!(certificate_script(8729, "8.8.8.0/24").is_err());
        assert!(certificate_script(8729, "100.96.0.0/16\n/system reset-configuration").is_err());
    }

    #[test]
    fn speed_profiles_use_upload_then_download_and_reject_bad_input() {
        let p = rate_profile_script(RateKind::Pppoe, "plan-10mbps", 10_000, 5_000).unwrap();
        assert!(p.contains("/ppp profile add name=plan-10mbps rate-limit=5000k/10000k"));
        assert!(p.contains("REPLACE_CUSTOMER_INTERFACE") && p.contains("authentication=pap"));
        let h = rate_profile_script(RateKind::Hotspot, "plan-30min", 2_000, 1_000).unwrap();
        assert!(h.contains("/ip hotspot user profile add name=plan-30min rate-limit=1000k/2000k"));
        assert!(rate_profile_script(RateKind::Hotspot, "bad name; /x", 1, 1).is_err());
        assert!(rate_profile_script(RateKind::Hotspot, "ok", 0, 1).is_err());
    }
}
