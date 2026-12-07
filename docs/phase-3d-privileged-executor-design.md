# Phase 3D.2B — privileged WireGuard executor (proposal)

Status: design for user approval only. No executor code, installation,
host changes or live networking are authorized by this document.

## Process and privilege boundary

A small separate Rust binary, provisionally isp-wg-agent, runs under a
dedicated non-login OS user with CAP_NET_ADMIN in its dedicated management
network namespace, not as root and not inside isp-api. The API has no
network-administration capability. CAP_NET_ADMIN is powerful within its
namespace; the service must be restricted to the owned management
interface. Systemd sandboxing, filesystem restrictions, a narrow capability
bounding set and no ambient privileges beyond CAP_NET_ADMIN are required.
The provisioning step creates the interface and keys on the lab host only
after explicit approval. No private key material in Git, application DB,
arguments, API responses or logs. The host key is supplied from protected
host-local storage; only its public key is used for ownership checks.

## Fixed operations and ownership

One configured interface name and expected public key, recorded when the
agent creates its interface, together with namespace identity and interface
index. No caller-selected interface, shell, arbitrary command strings,
routes, endpoints or executable paths. Use typed operations only: show
public peer state, add an authorized peer with exactly one overlay /32,
remove a peer. Prefer a narrowly scoped kernel interface implementation;
if using the installed wg binary, invoke a fixed absolute path directly
with validated typed arguments, never a shell. Never read or log a dump
containing private or preshared keys. Use public-only query operations.
Verify interface type, namespace, index, name and public key before every
mutation. Missing ownership record, unexpected identity, or ambiguous
state means stop; never adopt an existing interface. The namespace and
ownership record must be inaccessible to untrusted users; a second
privileged process must not modify this interface concurrently.

## Desired state and isolation

A separate read-only database login can select only an explicitly granted
view or function returning active authorized public keys, assigned overlay
/32 addresses and a desired revision. No access to secrets, user records,
financial data or writes. Authenticate PostgreSQL with validated TLS or
protected local transport; enforce complete, bounded consistent snapshots
and verify current revision before each bounded batch. Treat missing,
stale, truncated or invalid snapshots as errors, not as empty sets.
Use the pure planner from PR #18. Unknown or drifted peers are removed
before adding peers. No peer-to-peer forwarding; default-deny management
firewall and isolated routing must already be present before enabling
activation. No customer-supplied LAN destinations; later router workers
can dial only the authorized overlay address and approved API-SSL port.
Tenant-specific routing authorization is independent of the public key.

## Execution, failure and audit

Single active executor per interface: acquire an exclusive host lock file
in a protected local directory using a nonblocking OS file lock, and a
PostgreSQL session advisory lock on a dedicated pinned connection for
the whole run. The lock namespace/key is installation-wide and agreed by
all executors for this gateway; it is not supplied by a tenant. Neither
lock may be borrowed from a connection pool or silently reacquired after
failure. If either cannot be acquired, exit without changes. Before each
mutation, verify both locks and the original database session are still
held; loss, disconnection or uncertainty stops the run before further
changes, with no automatic reconnect or resume. Hold the local lock until
any in-flight operation has terminated, then require fresh observation
and both locks for a new run. Advisory locking is cooperative, not a
kernel fencing token: the executor must remain the only authorized writer
in its dedicated host namespace.

Bounded 128-operation plan and
provisional 5-second deadline per host operation, configurable only by
deployment operators. Timeout/partial failure stops the batch, reads the
actual state again, obtains fresh desired state and replans with bounded
backoff. Never blindly retry a write or assume success. Refuse additions
when revocations cannot be verified. Fail-closed firewall/quarantine
behavior must be demonstrated before live rollout. Separate desired state
from verified applied state and handshake observations; a successful
command is not proof of connectivity. Audit structured event, operation
count, interface identifier, revision, outcome and duration; no keys,
credentials, command output containing sensitive values or tenant secrets.
Dry-run is default: display redacted plan and counts, never mutate.
An operator-approved activation setting plus an approved lab host is
required for any live operation. The executor has no live effect until
the Phase 3D.4 firewall design is approved and its isolation controls
are installed and verified on that lab host, and the user gives a
separate explicit go-ahead for lab activation. Approval of PR #19 only
authorizes implementation and mock tests, not host changes. No automatic
production activation.

## Validation and approval gates

1. Approve this design and lab-only scope.
2. Implement adapter with mock process/kernel tests (no host side effects).
3. Verify dedicated namespace, ownership and least-privilege controls.
4. Test disposable Linux namespaces: add/remove, drift, rotation ordering,
   timeout, partial failures, restart, stale snapshots, foreign interface
   refusal, firewall isolation and redacted logging.
5. Review deployment-specific overlay collision, allocation budget,
   gateway configuration and host key custody.
6. Approve actual lab activation separately. Production is out of scope.

Any new schema begins at 0014 or later; never alter merged migration
history. No new dependency or executable implementation is proposed
until the design is approved. The planner and peer-intent PRs must pass
CI and merge in dependency order. Claude may develop read-only reachability
against an authorized overlay after those prerequisites, independently
of this proposal.
