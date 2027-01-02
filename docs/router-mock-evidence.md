# Router mock evidence (2 January 2027)

Status: evidence for review row 6.4, recorded by Claude from a test run on the merged code. Owner review,
not independent. Not an authorisation. **Scope: read-only.** There is no mutation job in the running code,
so no mock mutation has ever been run or recorded; row 6.4 for a write stays open until one exists.

What runs: `backend/api/tests/router_manager.rs`, against a disposable local TLS mock router
(`backend/routeros/tests/mock`), never a real router. Run on 2 January 2027, 3 tests, 3 passed, 0 failed.

| Case | Test | What it shows | Outcome |
|------|------|---------------|---------|
| Success | `tenant_scoped_read_manager_and_redaction` | A tenant-scoped read over the TLS mock returns data; another ISP cannot see it; the captured log holds no secret or raw reply. | pass |
| Success | `scheduled_mock_reads_share_leases_and_preserve_good_data` | Scheduled reads share leases, and a later bad read keeps the last good data. | pass |
| Failure | `health_distinguishes_unreachable_and_actionable_trust_failures` | Unreachable, wrong-certificate and wrong-login faults each get a distinct, redacted health state. | pass |

Redaction: outcomes are short fixed states, not router text. No password, certificate, address or raw
reply appears in the logs the tests capture.

Still open for row 6.4: one mock **mutation** success and one failure. They cannot be recorded until a
mutation job is built, and that waits for the owner's written authorisation.
