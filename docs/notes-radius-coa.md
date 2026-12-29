# RADIUS CoA and accounting notes

Status: design notes for learning. Not a commitment. Owner decides priority.

## RFC 5176 summary

RFC 5176 (Dynamic Authorization Extensions to RADIUS, 2008) defines how a server can push changes to a live session on a NAS. Updated by RFC 8559 (proxying).

- UDP port 3799 (radius-dynauth).
- Packet codes:
  - 40 Disconnect-Request / 41 ACK / 42 NAK — end session(s)
  - 43 CoA-Request / 44 ACK / 45 NAK — change attributes on live session(s)
- All attributes in a request are mandatory. Failure to apply any change → NAK.
- Identification attributes must match at least one session (Acct-Session-Id, User-Name, NAS-Identifier, Calling-Station-Id, Framed-IP-Address, etc.). Multiple matches are all-or-none.
- Authenticator is MD5 over packet fields + shared secret (same style as Accounting-Request).
- Event-Timestamp (55) SHOULD be included for replay protection when IPsec is not used.

Official text: https://www.rfc-editor.org/rfc/rfc5176

## What Stemic implements

Only the Disconnect half of RFC 5176.

- Encoder: `backend/api/src/radius_coa.rs`
  - Attributes: optional User-Name (1), Acct-Session-Id (44), NAS-Identifier (32)
  - Request Authenticator = MD5(Code+ID+Length+16 zero octets+Attributes+Secret)
  - Reply check for ACK (41) / NAK (42)
- Optional worker: `backend/api/src/radius_disconnect.rs`
  - Runs only when `RADIUS_DISCONNECT_WORKER=1` (off by default)
  - Claims rows from `isp.radius_disconnects`
  - Sends one UDP packet to the per-router target in `isp.router_coa` (default port 3799)
  - Secret sealed as `radius.coa.<router-id>`
  - Outcomes: acked / refused / failed / no_target
- Trigger: `POST /api/customers/{id}/disconnect` (or Online-now “End session”) only queues. Nothing is sent unless the worker is running and a target exists.
- Migration 0047 creates the tables. Never tested on real hardware.

## What is not implemented

- CoA-Request (code 43) that can change rate-limit or other attributes mid-session.
- Instant FUP or speed changes. Rate limits and Session-Timeout are set only in the authorize reply. A running session keeps those values until the next login or hourly re-check.
- Event-Timestamp, Message-Authenticator, and the full set of identification attributes from the RFC.
- Live testing against a real FreeRADIUS server or router.

## Accounting integration (for context)

- `POST /api/internal/radius/account` stores monotonic counters in `isp.radius_sessions` (monthly) and `isp.hotspot_sessions` (hotspot).
- Counters feed FUP on the next authorize via `radius::decide_service`.
- FreeRADIUS templates under `infrastructure/freeradius/` post JSON; nothing installs or starts them.
- Built and unit-tested against the database only.

## Direction

- Leave `docs/domain-types/` as reference only. Do not build a general router_jobs table yet.
- Current pilot path needs no router writes: payment → entitlement → RADIUS authorize/accounting → router enforces.
- Router writes remain blocked pending independent lab review and written authorization.
- Website features that add value without touching routers (extra devices, SMS campaigns, CSV import, etc.) can be built now.
