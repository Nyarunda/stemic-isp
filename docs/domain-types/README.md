# Stemic ISP — Domain Types Bundle (updated)

Domain-level Rust types, protocol functions, and sketches for the Network / Billing / Router boundary.

These files are **design artifacts only**. They contain no I/O, no live router access, and no activation of mutation paths.

## Files

| File | Purpose |
|------|---------|
| `router_jobs.rs` | Job identity, kind, state, claim, outcome. |
| `hotspot_access.rs` | Hotspot pass, access intent, device binding, activation clock. |
| `job_protocol.rs` | Pure `claim_job` / `complete_job` functions with tests. |
| `applied_state.rs` | Observed state used for drift detection. |
| `mock_worker.rs` | Control-flow outline and constraints for a mock-only worker. |
| `migration_sketch.sql` | Proposed tables (not an applied migration). |

## Control flow

1. Committed pass → `HotspotAccessIntent` (idempotent on pass_id).
2. Eligible intent → enqueue `RouterJob` (mutation kinds still return `MutationBlocked`).
3. Worker calls `claim_job` inside a short transaction.
4. Transport runs with no DB connection.
5. Worker calls `complete_job` after re-validating the claim.
6. On success, an `AppliedState` row is written for later drift checks.

## Safety constraints preserved

- No raw MACs, voucher codes, credentials, or unredacted router replies.
- Composite tenant keys and forced RLS on every table.
- Claim is scheduling coordination only; network fencing remains blocked.
- Mutation jobs cannot be claimed until fencing is independently verified.
- Fail-closed: uncertain or incomplete observations are treated as drift.
