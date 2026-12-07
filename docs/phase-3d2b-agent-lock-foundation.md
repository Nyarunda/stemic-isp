# Phase 3D.2B.1 — dry-run agent lock and ownership foundation

New workspace crate isp-wg-agent, separate from isp-api and RouterOS.
This first PR implements only the typed policy and mocked adapter contract.
The binary prints that it is non-operational. There is no live mode,
database connection, filesystem lock, kernel access, shell or socket.
No CAP_NET_ADMIN or host setup is requested. No key generation or private
key storage, and no key material in Debug or preview summaries.

The future adapter must hold a nonblocking OS lock on the protected
host lock file isp-wg-agent.lock and a PostgreSQL session advisory lock
on the installation-wide constant GATEWAY_LOCK_KEY, using the original
dedicated connection, not the pool. Acquire host then DB; release DB then
host. Guards own the resources and drop on errors. Both locks and
interface ownership are verified at startup and before each preview,
including a second lock verification after observing identity. A failed
check permanently stops that run; no automatic reconnect or reacquire.
Mock tests demonstrate contention, partial acquisition, timeout,
lost lock, partial observation and foreign-interface refusal.

Ownership requires a trusted previously recorded interface name,
namespace device/inode, interface index, WireGuard type and public key.
Observation may not create or adopt the ownership record. Operations
are Show, Add one validated desired peer, Remove one nonzero public key;
only redacted summaries are returned. The builder validates shape,
not authorization: the future command loop must use authenticated,
fresh desired snapshots and the existing reconciliation planner.
Five-second deadlines are an adapter contract, tested by injected
mock errors; actual time enforcement and cancellation belong to the
separate adapter PR. Partial network writes are impossible here;
the later mock adapter/loop must cover recovery after partial apply.

Per docs/phase-5-router-manager-design.md this agent only manages the
gateway's peer state. It does not dial routers, decrypt credentials,
run lifecycle checks, or implement Phase 4/5. All router dialing belongs
to the gated isp-router-worker path. No migration or third-party
dependency is added. Actual DB/file locking adapters, command loop,
privilege/namespace/firewall setup and live activation remain separate
reviews. User-approved firewall design, lab host and explicit separate
activation go-ahead are mandatory before any real network changes.
