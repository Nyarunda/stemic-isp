# Phase 3D.2B.28 — down-only fixture provisioner and approval format

**Preparation only. No run or merge authorization.** Base main 3bde0ca,
schema 34. #105 is merged. All four execution switches remain False.
No connection to the disposable VM, no actual namespace creation, mount,
link, firewall, sysctl, privileged dry run, migration or production
change. No 3B, 3C, target-specific work or live device access.

Owner-reported management prerequisites remain completed (restricted
provider SSH firewall tested on lab only, key-only SSH, VNC off outside
use). Exact approved kernel/nftables, disposable host, no snapshot/restore,
and management isolation requirements are unchanged. No local records,
addresses, machine/boot identifiers or secrets are committed.

## 1. Fixed namespace and link topology

The exact future start command (documentation only; do not run now):

    python3 -E -s -B /opt/stemic-lab/3a/provision_3a.py

Use only the root-controlled reviewed installation, trusted Python
interpreter and separately approved execution stage. All interlocks
remain False.

The candidate scripts/lab/provision_3a.py is a short-lived trusted-root
fixture creator; it is not a role service or a general namespace tool.
It builds a direct child user namespace with root-to-root and exactly
three distinct singleton UID/GID mappings, and three fresh network
namespaces owned by that child user namespace. The network namespaces
are resource, left endpoint, right endpoint. Each is initially empty
apart from a down loopback. There is no connection to eth0, no route
to the host, no bridge, no device taken from any existing namespace.

The only two veth pairs are:

| Resource end | Peer namespace | Peer end |
| --- | --- | --- |
| sl3a_left | left.net | sl3a_lp |
| sl3a_right | right.net | sl3a_rp |

All remain administratively DOWN. No addresses, routes, neighbors,
allow rules or interface raising are part of this provisioner.
The unrelated positive-control path, fixed synthetic addressing,
static neighbors and eventual link-up remain separate requirements
of the probe/fault orchestration package. This avoids committing
actual IP values and prevents a half-prepared test from passing as
a traffic proof.

The root-controlled parent directory /run/stemic-lab must already
exist as a real root-owned directory, with no group/other write or
symlink. The provisioner does not create this parent.
A fresh exclusive child directory under /run/stemic-lab/3a holds
bind-mounted nsfs pins: resource.user, resource.net, left.net,
right.net. No existing directory or fixture is adopted. The
operator and later supervisor own pin lifetime and serialize
lifecycle actions. The provisioner spawns direct children that
create the namespaces, waits for a bounded map/ready handshake,
writes exact UID/GID maps from trusted initial root, and holds
the children unreaped until both veths exist. Peer PID targets
are checked against the corresponding namespace pin; an unreaped
child cannot have its PID reused. Namespace parent/owner and
device/inode are checked before accepting each pin. Pin identity
is checked again around inventory/link creation. Trusted host
root and mount layout are prerequisites, not protected against
a malicious operator. The worker launcher from #105 consumes
the same fixed resource pins. Endpoint roles and their separate
unprivileged identities must be specified by the later probe PR.

Veth creation is scoped to the pinned resource netns via fixed
nsenter/ip arguments, with the peer created directly in its
verified held endpoint namespace. No veth is first created in
the management namespace. The provisioner itself is trusted
initial root and uses that authority only for fixed lifecycle
actions, mapping, mounts and namespace-scoped link creation.
It never supplies initial-namespace capabilities to worker roles.

After fresh inventories, release/reap only direct holder children;
bind mounts retain the namespaces. On partial failure leave the
down-only fixture and pins for independently verified operator
containment; never blindly unmount, delete, retry or adopt an
unknown fixture. A mount/command timeout is uncertain. Root
preflight, independent containment and exact cleanup/reboot
lifecycle must be completed before any execution authorization.
A cleanup protocol is intentionally not invented here before
the containment supervisor review. No service auto-start.

## 2. Reciprocal peer-ID manifest

Numeric ifindex and netnsid are local to their namespace; same
ifindex may occur in both endpoint namespaces. Check complete
inventories of all three pinned namespaces, exact names/kinds,
all links down, no master or reported XDP attachment, distinct
namespace identities and exact reciprocal peer ifindices.
The target namespace FD is passed to RTM_GETNSID using NETNSA_FD
from a short-lived child entered into the source netns. Require
a kernel sender, matching sequence, complete non-error reply,
one nonnegative NETNSA_NSID. Check both directions for each pair:
resource-to-peer and peer-to-resource, comparing that answer with
the actual reported link_netnsid. Resource-to-left and resource-to-
right nsids must differ. Never interpret a namespace-local index
as a host-wide identity or trust a name alone. Unknown, negative,
missing or ambiguous output blocks preparation. This is still a
snapshot check, not proof of absence of later replacement or all
kernel bypasses; independent supervisor must retain pins and verify
identity again before any link-up or containment action.

The local manifest carries the existing worker's links shape
(lo ifindex, each resource veth ifindex/peer_ifindex/peer_netnsid)
plus a peers map indexed by resource veth (peer pin, peer nsfs
device/inode, peer name/ifindex, reciprocal resource ifindex and
resource netnsid as observed from that peer). It also carries the
resource user/net namespace identities. No actual manifest is
checked in. Future consumers must validate the peers extension
against pinned FDs, not merely assert peer_pins_reviewed.

Design references, not measured evidence:
- Linux veth(4): https://man7.org/linux/man-pages/man4/veth.4.html
- Linux namespace-ID netlink definitions and iproute2 ip/ipnetns.c:
  https://kernel.googlesource.com/pub/scm/network/iproute2/iproute2/+/refs/heads/main/ip/ipnetns.c
- Linux user_namespaces(7):
  https://man7.org/linux/man-pages/man7/user_namespaces.7.html

Actual ABI, namespace policy, AppArmor, map permissions, bind
mounts and iproute2 output on the approved VM remain untested.

## 3. Two-stage approval-file format

Avoid the circular dependency of requiring a worker approval
containing resource IDs before the resource exists. There are
two distinct records. Neither is created here on any host.

**Bootstrap**: root-controlled local
/etc/stemic-lab/3a-provision-approved.json. Only after separately
explicit owner run authorization for down-only provisioning and
completion of preconditions. Scope 3A_DOWN_ONLY_PROVISION;
provision_authorized boolean; reviewed commit, four installed
script SHA-256 values, local machine/boot identity, host user/net
namespace device/inode pairs, three nonzero distinct mapped role
UID/GID and host UID/GID pairs, and explicit local attestations:
restricted provider firewall, key-only SSH, console available,
VNC off outside use, snapshots/backups off, no restore,
management-only eth0, owner self-review, dedicated VM and reviewed
fixture provisioning. No active worker authorization, resource
identity or link manifest accepted as bootstrap. No example
approved file or real values shipped. File size bounded, root
owned, regular single-link, no symlink or group/other write.

**Candidate**: generated only by a future authorized provisioner
at /run/stemic-lab/3a/approval-candidate.json. Mode 0600,
exclusive create, bounded JSON format_version 1, 3A_CLOSED_ONLY
scope. Contains the bootstrap binding/role/digest data, actual
resource IDs, links and reciprocal peers. run_authorized,
topology_reviewed, containment_ready, launcher_reviewed,
peer_pins_reviewed, local_install_reviewed and
ipv6_fixture_authorized are always False. It is not a run
approval and must fail the existing launcher/worker validator.
No automatic promotion, copy, or creation of the active approval
file. A pre-existing active approval blocks provisioning.

**Active record**: existing /etc/stemic-lab/3a-run-approved.json
format from #103/#105 with the new peers extension. Only the
operator may create it after separate explicit authorization,
review of actual local evidence, verifying peer FDs, completing
containment/probe/reboot dependencies and approving the exact
commit and VM. Do not simply flip flags as a substitute for
evidence. Worker roles need read-only access via reviewed local
file permissions (e.g. explicitly scoped read ACLs), no write
access or ability to replace it. Root-only bootstrap and
candidate remain private. No active file or manifest is shipped.
Approval is boot-bound and must not survive reboot as authority.
Every sign-off records owner self-review; the two AI collaborators
are not independent reviewers. Before 3C, a separate reviewer or
explicit re-acceptance of self-review is required.

## 4. Root dry-run acceptance cases — separate run approval section

These are proposed acceptance cases, not executed checks or
commands to run now. A separate owner **run** decision must name
the reviewed commit, exact VM, permitted dry-run cases, and
independent containment/console readiness. All required
preparation components must be reviewed first. Root dry-run
is not authorization to perform live traffic tests, 3B/3C or
subsequent runs. Keep every execution switch False until the
separately reviewed execution change.

| Case | Required evidence / result |
| --- | --- |
| Host/boot/version and protected install | exact approved OS/kernel/nft, digests, local identity; refuse drift, wrong host, non-root or unsafe file |
| Fresh namespace and map creation | exact direct child user parent, singleton UID/GID maps, three distinct netns owned by it; no host pin/adoption |
| Namespace entry | launcher enters verified user then resource netns; verify actual current/parent/owner identity; reject mismatched pin before work |
| Down-only veth provisioning | reciprocal FD-bound peer identity, complete inventories, all links down, no host/eth0 attachment, no external routes |
| IPv6 configuration | six per-veth values from #105 written only inside resource netns, read back before any link-up; management unchanged |
| Privilege drop for each role | separate real/effective/saved UID/GID, no supplementary groups, all five capability masks exact, no initial-namespace privileges |
| Descriptor and filesystem boundary | only approved stdio inherited, no host namespace handles or unexpected descriptors; installed files/approval protected |
| Seccomp installation | actual filter installed with NoNewPrivs; denied namespace entry/creation, privilege changes and prohibited socket families fail; no bypass or weakening to make tests pass |
| ip and nft under filter | fixed read-only ip JSON queries for links/address/route/rule, nft version and complete JSON readback succeed in permitted scoped role; observer only permitted read queries, no mutation |
| Exec child privilege | actual fixed ip/nft subprocesses preserve the expected reduced caps and seccomp restriction; no inherited privileged descriptor |
| Failure/uncertainty | mapping denied, bad pin, unsupported syscall/filter, incomplete dump or command timeout stops; no retry, no host fallback, independent containment verifies down |
| Management/unrelated controls | management remains usable, unrelated path remains unaffected; no resource allowance |
| Approval interlocks | no run without explicit authorization and reviewed execution change; candidate alone never grants role admission |

Root dry-run evidence must include exact versions, role masks,
redacted observations, failure/inconclusive cases and owner
self-review sign-off. It must not include public addresses,
credentials, actual machine/boot identifiers or raw sensitive
local manifests in shared artifacts. A passing parser fixture
is not a passing root dry-run. If any required kernel or
privilege behavior is unsupported, stop and review; never grant
host-wide privileges or relax the filter. The five-second
expiry question is 3C and is not tested here.

## 5. Offline tests and remaining review sequence

Offline CI exercises bootstrap shape, exact map text, reciprocal
peer identity including namespace-local ifindex reuse, malformed
or negative NSID reply, wrong peer namespace/extra link, candidate
refusal and hard interlock before OS access. No actual netlink
socket, fork, mount, namespace or privileged command in CI.
No runtime wiring, migrations or modifications to existing worker,
launcher or IPv6 interlocks.

This provisioner is a candidate, not a run-ready fixture. Remaining:
independent containment supervisor; packet probe/evidence collector
including unrelated path and static synthetic setup; fault/reboot
harness and complete cleanup; dry-run implementation and verified
local evidence as approved. Each separate PR requires review
before proceeding. The actual run approval is still absent.
