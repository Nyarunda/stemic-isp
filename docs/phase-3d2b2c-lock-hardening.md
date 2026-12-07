# Phase 3D.2B.2C — lock hardening follow-ups

Addresses manager review #36 items 1–4 and 6 in code; item 5 is a
mandatory real-lab test plan, not a claim of executed integration tests.
No migration, executable wiring, actual connection, or network mutation.

## Credential delivery

Require both database-url and ca.pem in the fixed systemd credential
directory. Operator provisions root-owned 0400 sources and protected
service-readable copies. Both files use identical no-follow descriptor
checks (owner, regular type, exact mode, one link, size). CA limit 128 KiB,
URL limit 4 KiB. CA bytes go directly to SQLx ssl_root_cert_from_pem,
not a path reopened after validation. Require nonempty certificate PEM;
Rustls validates actual certificate contents, trust and hostname with
VerifyFull. No TLS downgrade or environment overrides. Missing CA fails
closed. This is a mandatory explicit CA bundle, not a public-root fallback.

isp-secrets has a fixed-size Key with best-effort overwrite, not a
general zeroizing string. Reuse zeroize 1.9.2 already in Cargo.lock.
Wrap the URL buffer and decoded password in Zeroizing; parse only a
password-free authority/location with Url. Encoded passwords supported;
raw reserved delimiters must be percent-encoded. SQLx internally copies
the password into its options; this change cannot promise erasure of
every library copy or allocator buffer. No credentials in diagnostics.

## Shutdown

Generic consuming shutdown wraps the host guard in a quarantine guard.
Only a successful DB release drops it normally. Any error or cancellation
retains the host for the process lifetime, even for a backend that does
not hold a second reference. This is a deliberate fail-closed resource
retention, not automatic recovery; supervisor must terminate the process
and verify cleanup before any restart. No looping/retry after quarantine.
The real actor still holds its own guard reference until task termination.
If first ownership/lock verification and cleanup both fail, return both
redacted failure codes in InitialCheckAndCleanupFailed. No secret data.

## Mandatory disposable lab matrix (not run)

Before activation, after explicit lab approval:
- Real two-session int4/int4 and bigint key-space tests, query exact
  pg_locks predicate, lock contention and release. Manager verified basic
  SQL semantics against temporary PG16 in #36; repeat through this adapter.
- Actual PostgreSQL 17 primary and standby; initial and subsequent
  read-only/recovery checks must refuse. Simulate a backend PID mismatch
  with a deliberately incorrect recorded PID in a test-only harness.
- Delay acquisition response after server lock, force client timeout,
  prove local task joined and host held until join; second connection sees
  busy while remote session still owns key, then succeeds on fresh run.
- TLS: disposable private CA and matching server hostname accepted;
  wrong CA, wrong hostname, expired cert, missing or malformed CA and
  plaintext server rejected. Never use a production database or secret.
- Test actual host inode/mount/path refusal, cancellation and independent
  two-process contention with approved local tmpfs test fixtures.
- Verify quarantine requires process exit and cannot be bypassed by
  another in-process run. No router contact. Fencing, firewall checks
  and separate activation approval remain mandatory.

Run cargo audit and reviewed cargo deny policy before activation;
cargo deny configuration is still outstanding. Default CI uses mocks
only for agent lock code. No local Rust toolchain here; CI must confirm
format, compile and tests. Migration 0016 remains reserved for network
applied-state and 0017 for billing.
