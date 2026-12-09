# Phase 3D.2B.32 — R01/R02 endpoint and probe launcher preparation

**PREPARATION ONLY.** Base main 7028792, schema 34. All eight
EXECUTION_READY switches remain False. No VM connection, root
dry-run, packet transmission, sandbox installation, namespace
creation, production or live infrastructure operation. No 3B/3C.
Owner self-review remains the explicit independence exception;
AI collaborators are not independent reviewers. No merge or
execution approval is inferred from CI or this draft.

## 1. R01 endpoint corrections

Use distinct fixed control interfaces sl3a_cl and sl3a_cr, not
the last character of the endpoint name. Their future namespace
pins are control-left.net and control-right.net. The two resource
endpoints share the resource netns but not identity or interface;
left/right peer endpoints use their existing pinned peer netns.
The separate control topology has not yet been created. R03–R05
must create it with these exact bindings and verify reciprocal
peer identity and absence of any resource/management path.

endpoint_pair now requires all six endpoint bindings, exact
dedicated role identities, fixed pin/name/index relationships,
three distinct resource/peer namespaces and two distinct control
namespaces, neither host nor overlapping. Both address families
are validated even when only one is used, and each pair must
have different host addresses inside the already reviewed
documentation-only prefixes. No actual address values are added.
Wrong family, non-host address, overlapping identity, wrong
source address/port or old control naming fails. No arbitrary
destination, interface, payload or command is accepted.

## 2. R02 separate launcher profile

Existing worker tasks and their netlink-only socket policy remain
unchanged. New fixed tasks:
- evidence-down and evidence-up: existing distinct readback UID/GID,
  child-scoped CAP_NET_ADMIN, resource.net, worker sandbox, fixed
  probe_evidence_3a.py phase.
- probe-send and probe-receive: fixed case, phase and 32-character
  hexadecimal nonce; endpoint determined from the reviewed case
  plan, never caller-selected. Fixed probe_udp_3a.py action, pinned
  endpoint namespace and dedicated non-root identity; zero capability
  masks and separate probe filter.

The new task entry checks the launcher, worker, IPv6, evidence and
endpoint interlocks before approval read or OS actions. Existing
worker entry remains independently blocked. The root launcher
verifies the fixed install, host/boot/kernel, approved manifests
and exact resource user/netns parent/owner identities before
entry. Enter child user namespace first, then pinned target
netns. Check current identity and the full singleton UID/GID maps.
Drop all bounding/effective/permitted/inheritable/ambient
capabilities for probes, saved IDs and supplementary groups,
set NoNewPrivs, close descriptors above stderr, install the
separate profile and recheck context before exec. Endpoint
checks context before opening its traffic socket and again
after closing it. The fixed interface index query uses an
ordinary IPv4 datagram socket and SIOCGIFINDEX, not a packet
or raw socket; the target ABI requires dry-run verification.

The bootstrap accepts an optional probe_identities extension
containing exactly six mapped uid/gid/host_uid/host_gid records,
all distinct within each identity field from the existing three
worker roles. If present, all nine singleton mappings are
written and checked; root-to-root remains the only root mapping.
The non-authorizing candidate retains the extension and sets
probe_role_reviewed, probe_topology_reviewed and
evidence_readback_authorized false. Actual endpoint namespace
and address manifests are future R03–R05 work. No active
approval record generated or shipped.

### Probe seccomp candidate

Default EPERM, with a bounded syscall specification for CPython
startup, read-only file access, context inspection, timers,
stdio and UDP. Socket allow rules require AF_INET or AF_INET6,
SOCK_DGRAM with only enumerated CLOEXEC/NONBLOCK flags, and
protocol zero or UDP. No raw, packet, stream, Unix or netlink
socket. No clone, fork, namespace entry/creation, mounting,
ptrace, BPF, capability or identity changes. Restrict openat to
non-writing flags and ioctl to the fixed context/socket queries.
The existing worker filter is not widened. The readback role
continues to require namespace-scoped netlink privilege and is
not kernel-enforced read-only.

This is a candidate, not measured proof. execve remains permitted
for the fixed initial interpreter exec; seccomp cannot constrain
path strings or sockaddr contents. The profile alone does not
authenticate the launched binary, enforce destinations, prevent
all reads of accessible files or constitute a hostile-code
filesystem sandbox. Trusted installation, zero capabilities,
exact local role/namespace bindings, pinned isolated topology
and verified routing remain essential. File descriptor/fcntl
and socket-option boundaries and actual CPython/libseccomp
syscall compatibility must be independently reviewed and tested.
Do not broaden the filter or retain host privileges to make a
dry-run pass. No actual filter installation in CI.

## 3. Approval digests and console runbook

Every reviewed file change invalidates its previous SHA-256
binding. Refresh approval digests against the exact reviewed
commit and actual protected installation **before any separately
authorized dry-run or execution**, including supervisor, launcher,
provisioner, worker, IPv6 fixture, UDP endpoint and evidence
modules and later reviewed adapters. The launcher now checks
both new imported modules for all installed tasks; bootstrap
and candidate digest fields include probe_sha256 and
evidence_sha256. Verify supervisor_sha256 and every additional
runtime module where consumed. Refreshing digests is not approval;
never regenerate or promote an active approval automatically.
Existing local approvals must not be silently reused across
a file or commit change. Nothing is refreshed on any VM now.

If the peer identity cannot be verified: **isolation unverified,
use the console**. Do not guess a target or use an interface-name
fallback. Attempt the other verified peer independently, retain
local evidence and require out-of-band operator containment.
Do not delete or unmount unknown resources. This exact runbook
requirement must also appear in the runtime harness review.

## 4. Remaining gates and review sequencing

R01 correction and offline regression coverage prepared.
R02 launcher, map extension and candidate separate filter
prepared, actual privilege/filter evidence and fixture
integration still OPEN. No claim that either is run-ready.
The consolidated R01–R17 gate list in #109 remains authoritative.

Follow-up 2: isolated fixture networking, static neighbors,
DAD off, forwarding and supervised link-up prerequisites
(R03–R05). Must not enable link-up until independent policy
verification and external containment are proven.

Follow-up 3: independent witness acquisition, bound process
pipes and continuous independent firewall/carrier readback
(R06/R13). This PR only provides the fixed readback entrypoint,
not a running external collector or witness.

Follow-up 4: scoped containment actuator, independent lifecycle
owner, whole-tree tracking and both-peer failure handling
(R07–R09/R11). Review a root-owned systemd unit with dedicated
cgroup/process tracking, no automatic restart and separate
close-only stop hook; actual external owner death/stall and
cleanup proof remain required.

Follow-up 5: actual fault/reboot/teardown adapters and root
dry-run implementation (R10/R14–R17). Do not start this review
until follow-ups 1–4 are merged and reviewed. Explicitly prove
previous-boot bootstrap and active approval files under /etc
are refused or removed, despite persistence across reboot.
No automatic reauthorization, no snapshot restore. Repeat
the console wording and digest gate. Parallel closure and
measured timing remain R12, a separate prerequisite for 3C.

## 5. Offline verification

Test endpoint_pair over every case and phase, control names,
namespace/identity overlap, both address families, source binding,
fixed task plan, exact nine-role mapping, socket allow rules and
interlock order. Test check_context via mocks for correct role
and failures in host/boot, privilege, mappings, namespaces,
descriptor or interface identity. No real socket or privileged
action is performed by these fixtures. No VM or kernel proof.
No migration or runtime enablement.
