# Phase 3D.3 — desired gateway configuration

Pure Rust public configuration data only; no executor, router command
generator, network calls, migration or stored private keys.

The operator chooses a dedicated Linux interface name (wg- prefix, at
most 15 ASCII characters), gateway public key, UDP listening port and
advertised IPv4 endpoint. The endpoint port can differ from the local
listen port when an operator manages NAT. The gateway address is fixed
at 100.96.0.1/32. The existing peer allocator supplies unique router
addresses in 100.96.0.0/16, excluding reserved addresses. Each gateway
peer permits exactly its assigned router /32; never a LAN subnet or
default route. Input is validated as a complete desired snapshot, using
the reconciliation planner's validation, and sorted deterministically.

## Router-side settings (future approved lab only)

| Setting | Required value |
| --- | --- |
| WireGuard interface | Dedicated router-side interface, e.g. stemic-wg |
| Local key | Generated and retained on that router; never collected |
| Local address | Assigned unique overlay IPv4 /32 |
| Gateway peer public key | Operator-provided verified gateway public key |
| Gateway peer endpoint | Operator-provided advertised IPv4 and UDP port |
| Gateway allowed IP | 100.96.0.1/32 only |
| Persistent keepalive | 25 seconds, provisional NAT-friendly default |
| Route | Explicit host route to 100.96.0.1 through the WireGuard interface |
| API-SSL | Approved port, normally 8729; pinned router certificate |
| Management firewall | Permit API-SSL only from authorized gateway source |

The gateway requires explicit host routes to the assigned router /32s
because its own interface address is /32. Linux WireGuard allowed-IPs
and RouterOS allowed-address are cryptographic routing/authorization
rules, not proof that OS routes or firewall rules exist. These settings
do not install either. An advertised private IPv4 endpoint is allowed
for an isolated lab; reachability and ownership are not validated by
the pure builder. IPv6 and DNS endpoints are outside this increment.
The deployment must check overlay collisions, endpoint reachability,
source IP and routing, NAT, and key ownership separately.

No live configuration may be applied before the executor design is
approved, a lab host exists, Phase 3D.4 firewall isolation is reviewed
and verified, and the user separately approves activation. The public
key representation is not proof of possession. No changes to the
RouterOS crate, merged migrations or database schema.
