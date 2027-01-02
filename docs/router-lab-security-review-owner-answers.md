# Router lab security review: owner answers (2 January 2027)

Status: **owner review, not an independent third-party review.** The answers below were given by the
owner and checked by Claude against the running code. This is not an authorisation to connect to or
write to any router. Only the signed form (`docs/router-write-authorisation-template.md`) counts, and
the server and per-router switches stay off until then.

Questions: `docs/router-lab-security-review.md`.

## 1. Trust boundary

| # | Answer | Evidence |
|---|--------|----------|
| 1.1 | Yes | Payment creates an entitlement; RADIUS authorize decides on connect. No webhook, portal or staff path calls a router. |
| 1.2 | Yes | `main.rs` starts the disconnect worker only when `RADIUS_DISCONNECT_WORKER` is exactly `1`. |
| 1.3 | Yes | Authorize denies when the entitlement is unknown. The `AccessState::Uncertain` type exists only in the reference notes; the behaviour matches. |
| 1.4 | Yes | Disconnect secret sealed as `radius.coa.<router-id>`; not returned, not logged. |
| 1.5 | Yes, with a note | No route or worker connects to a router. The router library (`isp-routeros`) does contain connection, TLS and write code, and it is compiled into the binary, but the API calls only the script builders, the setup preview and a mock read. No call site opens a connection. |

## 2. Job protocol

| # | Answer | Evidence |
|---|--------|----------|
| 2.1 to 2.8 | Not applicable yet | The claim, lease, generation and snapshot design exists only in `docs/domain-types/job_protocol.rs`, not in code or migrations. |

## 3. Idempotency and desired state

| # | Answer | Evidence |
|---|--------|----------|
| 3.1 to 3.5 | Not applicable yet | There is no mutation job queue. |

## 4. Hotspot access

| # | Answer | Evidence |
|---|--------|----------|
| 4.1 | Yes | A pass follows a committed payment or a voucher redemption. |
| 4.2 | Not sure | The portal device limit (1 to 5) is read at each login and not snapshotted; lowering it does not remove devices already added. Reviewer decision needed before any write. |
| 4.3 | Yes | Only the HMAC device key is stored, not the raw MAC. |
| 4.4 | Yes | The 24 hour redeem window is enforced in `radius.rs`. |
| 4.5 | Not applicable yet | No activation path writes to a router. |
| 4.6 | Yes | The pilot path is payment, entitlement, RADIUS authorize. No router write. |

## 5. Disconnect and CoA

| # | Answer | Evidence |
|---|--------|----------|
| 5.1 | Yes | Identification attributes only. |
| 5.2 | Yes | Secret per router, sealed. |
| 5.3 | **No** | No packet capture or lab-router test is recorded. The code has never met a real router. |
| 5.4 | Yes | No CoA-Request (code 43) encoder exists. |
| 5.5 | Not applicable yet | CoA is not implemented. |

## 6. Network path and lab

| # | Answer | Evidence |
|---|--------|----------|
| 6.1 | Yes | RADIUS is published only on the tunnel address (`100.96.0.1:1812-1813`). |
| 6.2 | Not applicable yet | RadSec is not built. |
| 6.3 | Not sure | Lab router isolation and backup are operator actions, not checked in code. |
| 6.4 | Partial | A mock path exists; no recorded success and failure for a mutation. |

## 7. Tenancy

| # | Answer | Evidence |
|---|--------|----------|
| 7.1 | Not applicable yet | No mutation job queue. |
| 7.2 | Yes | Row-level security scopes router and secret reads. |
| 7.3 | Yes | The active ISP comes from the server-side session. |

## Evidence list

1. Worker default off: `RADIUS_DISCONNECT_WORKER`, yes.
2. Mock job success and failure recorded: not yet.
3. Disconnect capture on the lab router: not yet tested on hardware.
4. No hotspot, WireGuard or firewall write reachable from the running API: yes (the library code exists but nothing calls it).
5. `docs/domain-types/` not turned into a migration: yes.
6. Signed authorisation: not signed.

## Open before any write

- 5.3: test Disconnect on the named lab router, or record that it is untested.
- 4.2: decide the device-limit rule.
- 6.3: confirm the lab router is isolated and backed up.
- 6.4: record one mock success and one mock failure.
- Sign the authorisation form for the named router and job types.
