# Router lab security review checklist

Status: questions for the independent reviewer. Not an authorisation to write to routers.
Draws on `docs/domain-types/` (reference only) and `docs/notes-radius-coa.md`.
Router writes stay blocked until this review is answered and the owner gives written authorisation.

The domain-type files are design notes. They are not migrations and must not be built from until the owner says so.

## What the reviewer is judging

Possible future writes, none enabled today:

| Kind | In domain types | In the running code |
|------|-----------------|---------------------|
| Inventory / health read | `ScheduledInventoryHealth`, `ManualTestRead` | Not a general job queue |
| Hotspot provision / revoke | `ProvisionHotspotAccess`, `RevokeHotspotAccess` | Not built. Access is RADIUS authorize |
| WireGuard peer add / remove | `ApplyWireGuardPeer`, `RemoveWireGuardPeer` | Not built |
| Queue / rate change | `ApplyQueue` | Not built. Rate is set in Access-Accept |
| Disconnect-Request (code 40) | Not in domain types | Encoder + optional worker, off by default |
| CoA-Request (code 43) | Not in domain types | Not implemented |

Reference files (do not treat as code to ship):

- `docs/domain-types/router_jobs.rs`
- `docs/domain-types/job_protocol.rs`
- `docs/domain-types/hotspot_access.rs`
- `docs/domain-types/applied_state.rs`
- `docs/domain-types/mock_worker.rs`
- `docs/domain-types/migration_sketch.sql`

## 1. Trust boundary

| # | Question | What "yes" looks like |
|---|----------|------------------------|
| 1.1 | Can a payment webhook, portal request, or staff click reach a router without a queued job claimed by a worker? | No direct call. Payment creates entitlement; router checks it on connect. |
| 1.2 | Is the disconnect worker off unless an explicit flag is set? | `RADIUS_DISCONNECT_WORKER` unset or not `1`. Default off. |
| 1.3 | Does uncertain router state fail closed? | `AccessState::Uncertain` must not grant traffic. Authorize denies when entitlement is unknown. |
| 1.4 | Are router secrets sealed, never logged, never returned to the browser? | Secret name `radius.coa.<router-id>` (or equivalent). Logs and audit have no secret, no raw reply. |
| 1.5 | Can the app process reach router management (API, SSH, Winbox)? | Only the RADIUS/CoA ports it is given. Management stays on the lab network. |

## 2. Job protocol (from `job_protocol.rs`)

| # | Question | What "yes" looks like |
|---|----------|------------------------|
| 2.1 | Is a job claimable only in `Queued` or `RetryWait`? | `is_claimable()` is the only entry. Terminal jobs are not reclaimed. |
| 2.2 | Does claim of a mutation kind return `MutationBlocked`? | `claim_job` rejects anything that is not read-only. |
| 2.3 | Is the claim a lease with a deadline and a generation? | `JobClaim`: unique `claim_id`, `worker_incarnation`, `lease_deadline`, `generation` incremented on each new claim. |
| 2.4 | Must completion re-check claim id, generation, and deadline? | Mismatch or expired lease → `StaleClaim`. No write. |
| 2.5 | Is a snapshot taken at claim and re-validated at complete? | `ClaimSnapshot`: `router_revision`, `trust_revision`, `pin_digest` (digest only, never the secret). Revision change → `RevisionMismatch`. |
| 2.6 | Does a retry stop at `retry_deadline`? | Past the deadline → `RetryExpired`, not another attempt. |
| 2.7 | Is the SQL claim `FOR UPDATE SKIP LOCKED` (or equivalent)? | Two workers cannot take the same row. Not yet a migration; reviewer confirms the design before any table is added. |
| 2.8 | Does a failed job record a redacted outcome and back off? | `TransientFailure` → `RetryWait`. `PermanentFailure` → `Terminal`. No raw router text stored. |

## 3. Idempotency and desired state

| # | Question | What "yes" looks like |
|---|----------|------------------------|
| 3.1 | Does billing/network own desired state, and the router layer only apply it? | Job carries an idempotent command. It does not decide who should be online. |
| 3.2 | Is the idempotency key stable? | e.g. entitlement id or a digest of the canonical command. Same key does not double-apply. |
| 3.3 | Is `payload_digest` checked so a superseded command is discarded? | Old revision → `Discarded`, not applied. |
| 3.4 | Is the managed object id logical and stable? | Same `managed_object_id` on retry updates, does not create a second user/peer. |
| 3.5 | Is AppliedState written only after the router acknowledges? | Timeout leaves AppliedState unchanged. Incomplete observation counts as drift (`has_drift`). |

## 4. Hotspot access (from `hotspot_access.rs`)

| # | Question | What "yes" looks like |
|---|----------|------------------------|
| 4.1 | Is a pass created only after a committed payment or a single-use voucher redemption? | No pass from an unconfirmed callback. |
| 4.2 | Is the device limit fixed when the pass is made? | Domain types propose a snapshot. The running code does not snapshot: it reads the ISP's portal setting (1 to 5, default 1) at each login, and lowering it never removes devices already added. Reviewer decides whether a snapshot is needed before any router write. |
| 4.3 | Is raw MAC never stored? | Only HMAC (`device_key`) and `key_version`. |
| 4.4 | Is first activation limited (proposed 24 h from pass creation)? | After `redeem_by`, `RedeemByPassed`. |
| 4.5 | Is activation blocked until fencing and owner approval? | `ActivationBlocked` until the review passes. |
| 4.6 | Does the current pilot avoid this path entirely? | Payment → entitlement → RADIUS authorize. No router write. |

## 5. Disconnect and CoA

| # | Question | What "yes" looks like |
|---|----------|------------------------|
| 5.1 | Does Disconnect-Request carry only identification attributes? | User-Name, Acct-Session-Id, NAS-Identifier. No rate VSA. |
| 5.2 | Is the secret per router and sealed? | `radius.coa.<router-id>`. |
| 5.3 | Has Disconnect been tested on the lab router? | Packet capture or log with secret redacted. Database-only tests are not enough for a "yes". |
| 5.4 | Is CoA-Request absent? | No code 43 encoder. Mid-session rate change is not possible. |
| 5.5 | Before any production CoA, are Event-Timestamp and Message-Authenticator required, or is an accepted equivalent in place? | Reviewer states which control is enough. |

## 6. Network path and lab

| # | Question | What "yes" looks like |
|---|----------|------------------------|
| 6.1 | Is RADIUS inside the private WireGuard link by default? | Not exposed on the public internet. |
| 6.2 | If RadSec is proposed, is the listener tested and are client certificates required? | Template alone is not enough. Rotation designed before go-live. |
| 6.3 | Is the lab router disposable, backed up, and isolated from production customers? | `/system backup save` done. No production SSID on that device. |
| 6.4 | Is there a mock router path that must pass before any live target? | One success and one failure recorded, then a live target is configured. |

## 7. Tenancy

| # | Question | What "yes" looks like |
|---|----------|------------------------|
| 7.1 | Can a job for tenant A be applied to a router owned by tenant B? | No. `JobId` and `RouterRef` both carry `tenant_id`. |
| 7.2 | Does RLS (or an equivalent check) scope every router, job, and secret read? | A request cannot set another tenant. |
| 7.3 | Is the browser unable to choose the tenant? | Active ISP comes from the server-side session. |

## Evidence the reviewer should be given

1. Worker default off, and the flag name.
2. One successful mock job and one failed mock job, with redacted outcomes.
3. A packet capture or log of one Disconnect-Request on the lab router, secret redacted — or a written "not yet tested on hardware".
4. Confirmation that no hotspot, WireGuard, or firewall write exists in the running binary.
5. Confirmation that `docs/domain-types/` has not been turned into a migration.
6. The written authorisation the owner will sign: lab router identity, allowed job types (read-only first), and the date the authorisation ends.

## Pass bar

The reviewer can say yes only if all of these hold:

- Fail closed: uncertain state does not grant access.
- Worker off by default; mutation claim returns blocked.
- Jobs are idempotent, leased, and tenant-scoped.
- Secrets and raw replies stay out of logs, audit, and stored outcomes.
- The first live write, if any, is limited to the named lab router under written authorisation.
- The current pilot path (payment → entitlement → RADIUS authorize) needs no router write, and that remains the path until authorisation.

A "yes" on this checklist is not permission to build. The owner still has to authorise the named router and the named job types in writing.
