# Phase 3D.1 — WireGuard desired peer state

This stacked increment follows router inventory PR #15. Migration 0013
stores tenant-scoped desired peer registrations, not live network state.
It runs no wg/ip commands, creates no interfaces, and sends no packets.

## API

GET /api/routers/{id}/wireguard returns {desired_peer, applied:false}.
POST accepts {public_key, expected_peer_id}; use null for first registration,
or the current peer ID for rotation. POST .../wireguard/revoke accepts the
current expected_peer_id. Mutations require router manage/credentials
permissions and MFA, serialize with tenant writes, and audit the change.
Only canonical 32-byte nonzero base64 public keys are accepted; no private
key should ever be entered. The runtime does not generate or possess router
private keys. A valid encoding is not proof of possession or a handshake.
A retired router cannot receive a peer and retirement revokes its desired
peer atomically. Rotation revokes the old row and allocates a fresh address
in the same transaction; failure rolls back the previous revocation.

## Address allocation

Provisional installation overlay 100.96.0.0/16, hub reserved at .0.1.
A locked transactional PostgreSQL counter allocates unique /32s from .0.2 through .255.254. Failed inserts and rolled-back transactions do not consume addresses.
The single counter row serializes all peer inserts across tenants until commit.
This is acceptable for infrequent provisioning, not a packet-processing path.
Public keys are globally unique and historical addresses are not recycled.
A per-tenant lifetime budget of 1024 successful allocations is provisional.
Exhaustion needs operator intervention. The counter is inaccessible to the
runtime directly. The provisional lifetime budget limits successful
allocations; per-tenant rate limits and explicit operator pool configuration
remain deployment gates. Check
for collisions with all deployment networks before using the pool.
Identical inventory management IPs in different ISPs are never dialed.

## Next: privileged executor and connectivity

Use a small separately privileged, authenticated host-side reconciler,
with a strict typed allowlist, no arbitrary shell or customer-provided
commands, and host-only WireGuard private key custody. Configure the hub
address, endpoint, key and routing policy outside the application.
Each peer must be bound to its unique /32, with no tenant-to-tenant
forwarding or access to platform services. Validate route ownership and
deny arbitrary destination dialing; router operations target the authorized
overlay address, not a tenant-supplied private inventory IP. Host firewall
rules and isolated routing must precede activation. Persist applied
generation and observed handshake separately; enforce old-key removal
before a replacement is usable. Support reconciliation after crashes and
revocation with bounded retries. Test in disposable network namespaces
before touching a router. No connectivity check, provisioning, tunnel
health, live rotation or revocation is claimed by this increment.
