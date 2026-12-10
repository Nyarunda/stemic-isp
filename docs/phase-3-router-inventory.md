# Phase 3A–3C: router inventory and credential registration

This increment adds migration 0012, tenant-scoped router registration,
metadata editing, replacement of connection details/credentials, and
retirement, with a Vue inventory screen. **There is no network I/O.**
Registration does not assert that a router is reachable, authenticate to
it, inspect it or change it. The UI first displayed Not tested; it now shows the latest stored health reading (read-only, never a live connection).

## Access and data

New permissions routers.read, routers.manage and routers.credentials.
Owners and admins have all three; technicians have read only. Finance,
support, viewers and platform-only staff are not granted access.
Credential creation and replacement additionally require verified MFA.
All writes revalidate tenant membership under a tenant advisory lock.
RLS uses the selected tenant and excludes unscoped/platform-only access.
Identical names and management endpoints may occur in different tenants.
Within a tenant, live names (case-insensitive) and IP/port pairs are unique.

The first registration version deliberately accepts only RFC1918 or
100.64.0.0/10 IPv4 management addresses, an API-SSL port (8729 default)
and an operator-supplied SHA-256 certificate fingerprint. No plaintext
transport, DNS or publicly routed addresses are accepted. A private IP
is **not** proof that an endpoint is safe; it is just an inventory
constraint. Before actual connection attempts, a worker must verify an
authorized tenant-specific tunnel/route and destination allowlist and
prevent access to host/service/metadata networks. Shared private IPs
across tenants require isolated routing; no direct host dialing.

Username and password are encrypted together using the existing per-ISP
envelope encryption and associated data, in a reserved router.<UUID>
secret. The FK prevents a router referencing another tenant's credential.
Generic credential APIs cannot overwrite or list canonical router.<UUID> names. Existing generic names such as router.main continue to work; any pre-existing canonical UUID names need operator review before migration.
Concurrent first-key creation is serialized. No API returns the username,
password, ciphertext or secret reference. Endpoint/pin changes require
fresh credentials; metadata edits cannot redirect a stored password.
The revision guards stale writes; registration and credential rotation are
atomic. Retirement is irreversible in this increment, preserves inventory
history and encrypted credentials (purging/retention is future work),
and does not touch hardware. Audit records capture operations, not secrets.

## API

| Method | Path | Purpose |
| --- | --- | --- |
| GET | /api/routers?limit=50&after=UUID | Keyset-paginated list, max 200 |
| GET | /api/routers/{id} | Inventory details |
| POST | /api/routers | Register metadata and connection |
| PATCH | /api/routers/{id} | Replace name/site with expected revision |
| PUT | /api/routers/{id}/credentials | Replace endpoint, pin and credential atomically |
| POST | /api/routers/{id}/retire | Retire with expected revision |

POST accepts metadata {name,site} and connection
{management_ip,api_port,tls_fingerprint,username,password}. PATCH uses
{revision,metadata}; PUT uses {revision,connection}. All fields are
validated. Conflicts return HTTP 409; foreign tenant resources return 404.
Retired records cannot be edited.

## Validation and next steps

Real-router testing is deliberately deferred. Integration tests exercise
tenant isolation, permission denial, invalid endpoints, encrypted storage,
reserved namespace, duplicate rollback, revision checks, rotation, retirement
and auditing. CI must validate migration and current application together.
No new dependencies. No external service required for inventory.

Phase 3D: isolated WireGuard peer lifecycle, endpoint authorization,
safe connectivity checks, worker credential retrieval, certificate
verification and capability persistence. Do not connect to arbitrary
inventory IPs until those controls exist. Later: read-only support
assignments, CA/public-root trust configurations, IPv6/DNS where justified,
router groups, locations, monitoring and approved configuration changes.
