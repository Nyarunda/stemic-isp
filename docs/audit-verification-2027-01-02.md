# Outside audit: what the code shows (main at dfa488e)

An outside audit and a second agent's reply were read against the code. Each finding below was checked in the source. Nothing was run against a router or the server.

| # | Finding | Result | Evidence |
|---|---------|--------|----------|
| 1 | Docker RADIUS accounting drops hotspot sessions (no device address) | **Confirmed** | `deploy/docker/radius/stemic_rest` accounting body has no `calling_station_id`; `record_hotspot` returns silently when it is empty (`routes/radius_service.rs`). Authorize does send it. |
| 2 | Session identity is `tenant_id + session_id` | **Confirmed** | Primary key `(tenant_id, session_id)` on `radius_sessions` (0046) and `hotspot_sessions` (0049); `router_id` is a column, not part of the key. Needs two routers of one ISP to present the same Acct-Session-Id, so it cannot happen with one router. |
| 3 | M-Pesa verification queue can starve | **Confirmed** | `mpesa_status.rs`: the candidate query takes the oldest 20 `pending` receipts. A receipt past `MAX_QUESTIONS` stays `pending`, so it is picked again every round and only `continue`s. 20 such receipts block all newer ones. |
| 4 | `plan_routers` not enforced at sale or login | **Confirmed** | `plan_routers` is used only by plan management screens (`plans.rs`, `router_plans.rs`, readiness). `portal.rs` and `radius.rs` do not read it. |
| 5 | Raw MAC kept in failure tracking | **Confirmed, and it corrects an earlier statement** | `routes/radius.rs` binds `format!("radius:{mac}")` into `voucher_attempts.ip`. That table rejects update and delete (trigger in 0023), and nothing purges it. Earlier answers in this project said the raw MAC is never stored. That is true for sessions and devices (keyed code only) but not for this table. Review row 4.3 should not stay "Yes". |
| 6 | RADIUS router identity not bound to source | **Confirmed** | The REST body carries only the claimed `NAS-Identifier` (`stemic-<tenant>-<router>`, parsed by `nas_from_identifier`); no source address is sent. One shared secret for the tunnel range. Fine for one router, not for a second ISP. |
| 7 | Router manager is mock only | Already known | `state.router_mock`; gated by the review and written authorisation. |
| 8 | Sealer not wired | Fixed in #313 | Sealer is wired; nothing sends a status question yet. |

## Proposed fixes, one PR each, none touching a router

1. Accounting: add `calling_station_id` to the Docker accounting body (needs the RADIUS container rebuilt on the server).
2. Verification queue: mark a receipt `failed` (manual review) when questions are used up, raise the alert once, and leave it out of the candidate list.
3. Session key: add `router_id` to both session keys (migration) and to the conflict targets.
4. Failure tracking: store a keyed code of the MAC instead of the raw value, stop writing raw values, and define retention (the table is append-only today, so old raw rows need an owner decision).
5. Plan-router enforcement in the portal and in authorize.
6. RADIUS identity: design first (source address, then per-router secret), before a second ISP is added.

Not treated as findings: the scale figures in the audit are illustrations, and the audit itself says it is not a go-live certificate.
