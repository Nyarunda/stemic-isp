# Phase 3D.2B.44 — 5C2b3a: down-only offload and independent preflight

Preparation only. Base ac60ddd (merged #122), schema 34, 0035 unused.
All twenty previous execution switches and the new preflight switch
remain False. No VM access, tool query, installation, network change,
capture, tracing, service execution, root dry run, reboot, teardown,
3B or 3C. No link-up authority.

## Scope and review split

Complete the two remaining #119 inventory findings first: fixed down-only
offload preparation and a producer for independently reviewed approval
fields. Owned packet-window admission and confined direct-child tracer
remain separate implementation/review work in 5C2b3b. Do not begin 5C3
until both sub-slices are reviewed and all their prerequisites are met.

## Tool approval field producer

offload_preflight_3a.py provides two hard-gated local candidate operations,
binary-candidate and tool-candidate. Neither is authorized to run now.
Both require the protected bootstrap, matching installed source digests,
approved host/boot, explicit tool-preflight authorization and no active
approval.

The first hashes the exact fixed protected installed binaries without
executing them. Its observations are not an approved allowlist. The
reviewer must compare with independently trusted package/dependency
provenance before recording reviewed_inventory_binary_sha256 and
inventory_binary_provenance_reviewed. The second requires these reviewed
hashes before executing fixed version queries and rechecks the binary
files after each query. No untrusted binary is executed merely to
discover its version. Output is a non-authorizing inventory_tools
candidate; inventory_tools_reviewed remains False. The reviewer supplies
the reviewed map in the bootstrap separately. No automatic transfer,
installation, approval promotion or fallback to another tool path.

For actual future offload preparation, require the dedicated acquisition
identities and explicit offload_preparation_authorized in the bootstrap.
The reviewed tool manifest must match the independently supplied hashes.
The provisioner rechecks exact version outputs and hashes before making
any fixture changes. Missing tools, unsafe paths, mismatched versions or
hashes block. Tool versions and hashes are not shared-library integrity
proof; pin package, loader, libraries, file capability and dependency
provenance before actual execution. All path, filesystem and fixed query
behaviour remain untested on the VM.

## Down-only disable step and offload field producer

After the existing down-only network configuration, a separately
authorized provisioning step checks all five fixed namespace inventories,
MAC/ifindex bindings, no admin-up or carrier-up links, and reciprocal
resource and control peer identity via the existing FD-bound NSID checks
before and after each fixed tool command. It uses only the exact pinned
ethtool and the six approved veth interfaces. For each fixed feature
(tso, gso, gro, lro, tx and rx), query the actual state; skip already-off
features, refuse fixed-on required features, issue only the fixed disable
operation when on, and query again. Never change loopback, unrelated
interfaces or other feature names. Never raise a link. Final full feature
readback must also prove dependent packet-accounting features off; any
remaining enabled required feature is a blocker, not a silent exception.
No attempt to undo or retry an uncertain write. A failure stops
provisioning without producing a successful candidate.

The provisioning process, not the tested persistent collector, acquires
complete feature maps for all eleven interfaces after all writes.
These maps are proposed inventory_offloads fields, not proof or approved
expected values. The candidate also carries inventory_tools and the
independently reviewed binary hashes, with all review flags False.
The independent reviewer checks the complete proposed maps and later
authorizes their use in a protected active approval. The separate
persistent scoped collector must then acquire and match the exact
approved maps. Neither its own output nor a successful write can
self-certify its expected baseline.

Every map is limited to 128 feature entries and 96-character feature
names with exact on/off/fixed values. To accommodate eleven complete
maps and digest/identity fields, the shared protected approval and
bootstrap reader and candidate writer now use a bounded 128 KiB cap
instead of 16 KiB. This proposed cap is a review decision; no truncation
or permissive parsing. Root ownership, regular single-link files and
no-follow reads remain required. Actual feature-map size, command
compatibility, dependency effects and latency are dry-run questions.
No assumption that all Ubuntu veth features can be disabled; refuse
rather than weaken packet accounting. The provisioner still uses its
existing trusted initial-root command runner. Full scoped mutation
authority, NSID helper confinement, TOCTOU/serialization and actual
kernel behavior are mandatory pre-run review items.

## #122 startup and phase handoff

The fixed startup plan now orders the supervisor and independent reader
before the five persistent collectors. When inventory streaming is
reviewed, startup checks the complete active tool and feature maps,
independent binary hash binding, completed preparation marker and all
four explicit review flags before admitting any child. Collectors also
validate these fields before entering scope. This prevents the old
supervisor/reader startup delay from aging early inventory observations,
but sequential collector admissions may still delay first consumption.
Measure startup, backlog, tool duration and the one-second freshness
bound. Existing systemctl, fsync and watchdog timing limits remain
unproven.

5C3 must define a sealed phase handoff: retire the down-only collectors,
account for every outstanding tool child, prove complete exit/reaping,
invalidate all down observations, and independently admit a distinct
up-phase inventory with its own immutable identity and evidence
contract. No reuse/reset of old admission roles, no silent loss of
readback or fault handling, no interval in which stale down evidence
authorizes a link action. The inventory sandbox may send netlink and
has an ordinary datagram ioctl socket; it must not survive into a
witness window unless a separately reviewed tighter profile proves
non-interference. No phase handoff or link mutation is implemented here.

## Remaining 5C2b3b and 5C3 gates

Owned packet-window admission and direct-child trace provenance remain
open: fixed per-window identities and arguments, sole owned ready/result
pipes, exact sequence and timestamp binding, nonblocking owner
scheduling, child reaping and containment on any uncertainty; no broad
ptrace or arbitrary attach. No capture or tracer entrypoint added here.
Existing #120 acquisition remains disabled. Before 5C3, review and
merge the owned acquisition and tracer implementation plus the
complete offload/preflight review. 5C3 still needs reciprocal runtime
pin proof, complete up-state inventory, authenticated phase handoff
and serialized controlled link-up. 5D remains fault/reboot/teardown
and root dry-run protocol. DrainInspector.verify stays False.

Carry forward all previous findings: actual watchdog timing including
systemctl and sync latency, cgroup ownership, close serialization,
libsystemd/libseccomp/strace dependency provenance, scoped actuator and
NSID helper, IPv6 noise (never silently filtered), actual kernel cookie
and packet statistics, down routes/neighbor/DAD and persistence, full
kernel-reference drain, previous-boot approval rejection, management
and unrelated controls. If identity cannot be verified:
**isolation unverified, use the console**; attempt the other verified
peer. Parallel closure and measured timing before 3C.

The registry now includes offload_preflight_sha256 (21 runtime module
digests and four systemd unit digests). No digest refresh grants approval.
Offline tests cover independent hash/version production, flag and digest
binding, fixed disable intent and fixed-on refusal, complete maps,
mocked provisioning write/readback sequence, collector-last startup
and hard gates. CI runs no real tool or namespace operations.
