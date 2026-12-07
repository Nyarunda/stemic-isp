# Phase 3D.5 — typed RouterOS provisioning values

This increment derives a single router's intended settings from the
validated Phase 3D.3 GatewayConfig. It contains no RouterOS command text,
private key, executable script, network operation, API endpoint or UI.
The caller is trusted server-side code and must authorize the tenant,
router, active peer and inventory port before selection. A public key
lookup is not authorization. Do not expose the full gateway configuration
to tenants; return only the authorized router's settings.

| RouterOS setting | Typed value |
| --- | --- |
| WireGuard interface name | stemic-wg (reserved dedicated name) |
| Interface address | Allocated router IPv4 /32 |
| Registered local public key | Expected router key; generated on router |
| Peer public key | Validated gateway public key |
| Endpoint | Operator-controlled IPv4 socket address |
| Allowed address | Gateway 100.96.0.1/32 |
| Persistent keepalive | 25 seconds |
| Explicit route destination | Gateway /32 via dedicated interface |
| Management source | Gateway /32 |
| API-SSL service port | Authorized inventory TCP port |

Unknown keys and zero service ports are rejected. The builder emits no
other router addresses, broad allowed-address, default routes, arbitrary
interface names or credentials. It is deterministic and reuses the
gateway builder rather than inventing a parallel validation policy.
The API-SSL port must come from the authorized inventory record.

Future UI/provisioning workflow: select authorized router; verify RouterOS
version supports WireGuard; confirm reserved interface name is unused or
owned; generate local key on device; verify its public key matches the
registration; review desired values; apply only after separately approved
lab and firewall gates. Install verified router-side firewall and explicit
host route without broad management exposure. Verify API-SSL certificate
pin before login. RouterOS v6 does not support WireGuard; no fallback to
public management access or plaintext. Existing interfaces, certificates
and firewall rules are not modified by this increment.

Depends on PR #21 (gateway config). Stacked PR until #21 is merged;
retarget/synchronize only with user authorization, no force-push.
No migrations or dependencies. No backend/routeros changes.
