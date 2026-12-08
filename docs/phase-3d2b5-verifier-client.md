# Independent SQLx verifier — isolated lab adapter

Independent of PR #59 (local mock IPC); based on merged 0019. No
migration, runtime grant, service activation, actual database connection
or kernel/network effect. The client is not called by main or the helper.
No issuance or report method. This is the read/verify half of a future
real helper integration, not an end-to-end activation.

The adapter opens a single dedicated SQLx connection from the same
protected credential loader used for the agent, with a distinct immutable
profile: WG_VERIFIER_DATABASE_URL_FILE must select
/run/credentials/isp-wg-helper-lab.service/database-url, and ca.pem in
the same directory. Role must be isp_wg_verifier. VerifyFull TLS,
protected descriptors, bounded file sizes, no root, PG* overrides,
pgpass, query parameters, alternate role or logging. Existing agent
profile is unchanged. The service name/path are provisional for lab
review; no service file or credential is installed.

The original verifier session PID, backend start and postmaster start
are captured at connect. Each check uses a fresh statement, requires
the same original session facts and login, primary/read-write and READ
COMMITTED, then invokes only isp.wireguard_verify_bound_epoch with
bound parameters. All five UUID identities and the pending epoch are
fixed for the lifetime of the verifier. Operator-provisioned identity
and helper-generated challenge must originate outside untrusted IPC.
The DB wrapper verifies the issuer's committed live epoch and exact
advisory lock. A verifier has no way to issue or change an epoch.

A check moves the original connection out of the handle before awaits;
any error, timeout or cancellation drops it, with no reconnect. The
returned non-cloneable token is DB-only evidence, consumed against an
exact binding within the five-second full-query window. It does not
authorize a mutation or a report. Proofs do not establish continuing
authority after return. The future helper must never treat the token
as a substitute for supervisor lease, real host/resource exclusion,
durable journal, actual observation or independently verified firewall.
No conversion to MockEvidence booleans is implemented.

CI compiles the SQLx client and tests input binding, session fact
mismatch, freshness and permanently stopped handles. Migration 0019
already has real PostgreSQL tests for the SQL contract; these new Rust
unit tests do not execute the SQLx query, connect to a real server or
test the TLS handshake. Actual SQLx TLS, cancellation during a real
query, wrong-role/primary and connection-loss testing requires the
separately approved disposable lab with restricted verifier credentials.
No runtime EXECUTE grants or reporting enable here.

Future work: review #59 and this client; implement coordinator issuance
on the original pinned connection, independent verified host/supervisor
evidence, helper admission wiring and lab fault tests. Do not enable
the real path based on passing CI. Firewall/quarantine, Router Manager
and adaptive monitoring each remain separate owner-approved designs.
