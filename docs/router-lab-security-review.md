# Router lab security review checklist

Status: questions for the independent reviewer. Not an authorisation to write to routers.
Draws on `docs/domain-types/` and the notes in `docs/notes-radius-coa.md`.
Router writes stay blocked until this review is answered and the owner gives written authorisation.

## Scope the reviewer is asked to judge

Possible future writes, none of which are enabled:

- Hotspot user or profile setup
- WireGuard peer add/remove
- Firewall isolation rules
- Disconnect-Request (code 40) already exists but the worker is off by default
- CoA-Request (code 43) is not implemented

Reference only, do not treat as code to build:

- `docs/domain-types/router_jobs.rs`
- `docs/domain-types/hotspot_access.rs`
- `docs/domain-types/job_protocol.rs`
- `docs/domain-types/applied_state.rs`
- `docs/domain-types/mock_worker.rs`
- `docs/domain-types/migration_sketch.sql`

## Questions

### Trust boundary

1. Can a payment webhook, portal request, or staff click reach a router without passing through a queued job that is claimed by a worker?
2. Is the worker off unless an explicit flag is set, and does the flag default to off?
3. Does a missing or uncertain router state fail closed (access stays closed) rather than fail open?
4. Are router secrets sealed, never logged, and never returned to the browser?

### Job protocol

5. Is each job idempotent, so a retry cannot apply the same change twice?
6. Is the claim `FOR UPDATE SKIP LOCKED` (or equivalent) so two workers cannot take the same job?
7. Does a failed job record the outcome and back off, rather than loop forever?
8. Is there a mock router path that must pass before any live target is configured?
9. Are mutation jobs blocked in the current build, as the domain-types notes require?

### Disconnect and CoA

10. Does Disconnect-Request carry only identification attributes (User-Name, Acct-Session-Id, NAS-Identifier)?
11. Is the shared secret per router, sealed as `radius.coa.<router-id>`?
12. Has Disconnect been tested on the lab router, or only against the database?
13. Is CoA-Request absent, so mid-session rate changes cannot be pushed yet?
14. Are Event-Timestamp and Message-Authenticator required before any production CoA, or is an equivalent control accepted?

### Network path

15. Is the default RADIUS path inside the private WireGuard link, not on the public internet?
16. If RadSec is proposed, is the listener tested, are client certificates required, and is certificate rotation designed before go-live?
17. Can a compromised app process reach router management (API, SSH, Winbox) or only the RADIUS/CoA ports it is given?
18. Is the lab router a disposable device, backed up, and isolated from production customers?

### Data and tenancy

19. Can a job for tenant A ever be applied to a router owned by tenant B?
20. Does RLS (or an equivalent check) scope every router, job, and secret read?
21. Are AppliedState updates written only after the router acknowledges, and left unchanged on timeout?

### Evidence the reviewer should see

- Worker default off, and the flag name.
- One successful mock job and one failed mock job, with recorded outcomes.
- A packet capture or log of one Disconnect-Request on the lab router, with the secret redacted.
- Confirmation that no hotspot, WireGuard, or firewall write exists in the running binary.
- The written authorisation text the owner will sign, naming the lab router and the allowed job types.

## Pass bar

The reviewer can say yes only if: fail closed holds, the worker is off by default, jobs are idempotent and tenant-scoped, secrets stay sealed, and the first live write is limited to the named lab router under written authorisation.
