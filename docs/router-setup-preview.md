# Router setup preview and dry run

`POST /api/routers/{id}/setup-preview` (permission `routers.read`, tenant-scoped) returns, for one router and one kind
of setup (`hotspot`, `pppoe`, `wireguard_peer`, `radius`, `api_ssl`, `bandwidth_profile`):

- the exact text to paste by hand, built by the same pure builders the Scripts dialog uses;
- what that text would do, counted from the text ("N commands, M change something, K only read");
- checks against data Stemic already holds (registered tunnel key, profile-name clashes between plans, a fingerprint on
  record, a RADIUS address given);
- numbered steps with the output to expect, including reading the certificate fingerprint;
- the approvals still missing.

## What it is not

- Everything in the answer is `simulated: true` and `verified_against_router: false`. Nothing is checked on a router.
- No router is contacted. No job, change run or other row is created. The only write is one audit line,
  `router.setup_preview`, holding the kind and nothing else (no names, addresses or plan names).
- There is no apply route. `apply.available` is always `false`, whatever the switches say, and the Apply button in the
  dialog is permanently disabled with the reason.
- The two approvals that are not represented in Stemic (independent lab review, written owner authorisation) are always
  reported as outstanding. The server-wide and per-router write switches are reported as they are and never changed here.
- No password, shared secret or private key is ever in the text. Secrets are typed on the router, so nothing needs masking
  in the screen; the dialog says so.

## Tests

`backend/api/tests/router_setup_preview.rs`: every kind is simulated, labelled, secretless and gated; bad input is refused;
the audit holds a fixed word only; no `router_jobs` or `router_change_runs` rows exist afterwards; another ISP gets 404 and
anonymous callers 401. Builder unit tests are in `backend/routeros/src/setup_script.rs`.
