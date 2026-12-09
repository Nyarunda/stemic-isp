# Phase 3D.2B.27 — namespace-pinned 3A role launcher

**Preparation only; execution blocked.** Base main 2499ecc, schema 34.
PRs #103 and #104 are merged. All three execution interlocks remain
False. No VM connection, lab execution, privilege installation,
namespace creation, production access, migration, 3B or 3C.
Owner approval is for preparing one draft for review, not merging or
running. A separate explicit run approval is still absent.

## 1. Owner pre-run update

Provider firewall applied only to the disposable lab and tested,
SSH restricted to operator IP; key-only SSH login completed; VNC
off outside use. All are owner-reported, not independently checked
by ChatGPT. Approved kernel and nftables baseline remains unchanged.
No public addresses, credentials, actual machine/boot IDs or local
approval record belong in this repository. No snapshot or restore.
Management eth0 is outside every test namespace and path.

Operator and reviewer remain the owner (self-review). Independence
is weaker than a separate human reviewer; every sign-off must
record this exception. Neither AI collaborator is an independent
reviewer. Before 3C, nominate a distinct reviewer or explicitly
re-accept self-review. No sign-off or run approval implied here.

## 2. Candidate launcher boundary

scripts/lab/launcher_3a.py supplies fixed local tasks: configure,
enforcer, readback, observer, ipv6-down and ipv6-up. It refuses any
other task. No shell, caller-selected namespace/path/arguments,
automatic restart, network grant, interface creation or link raising.
It does not perform containment or collect traffic evidence.

The first action is a hard execution interlock, before any local
approval read or OS action. All worker and fixture interlocks must
also be true in a separately reviewed future execution change.
Do not change these flags now. Only pure policy fixtures run in CI.

The future trusted root operator installs the reviewed files under a
fixed root-owned directory, with no writable ancestors or symlinks,
and starts the launcher with sanitized Python environment (-E -s -B),
no user site or inherited interpreter settings. Root owns this
boundary; code imported from an arbitrary checkout is not trusted.
Check the launcher, worker and IPv6 fixture digests against the
protected boot-bound local approval. No approved record shipped.
The interpreter, libraries, installed dependencies and root
installation process are part of trusted local baseline and must
be inspected before execution. Code hashes do not attest OS packages.

### Namespace lifecycle and remaining provisioning dependency

This launcher consumes **pre-provisioned**, pinned user and network
namespace descriptors at two fixed local bind-mount paths. It does
not create the namespaces or veths. The trusted fixture provisioner
must create a fresh direct child user namespace with root-to-root
and exactly three separate singleton UID/GID maps, then create its
owned resource netns; the peer namespaces and unrelated controls
are separate. Setgroups must be available to the trusted child-root
during role setup; otherwise stop rather than weaken role checks.
Host IDs must be dedicated and non-overlapping with existing
workloads. Pins and installed code must be root-controlled.

The eventual fixture orchestration must supply the concrete,
reviewed namespace creation/pinning, peer setup, static test
addresses/neighbors and cleanup, using only local approved synthetic
values. No live address is accepted or recorded by the launcher.
The current implementation verifies the two resource pins and their
parent/owner identities, not the actual remote veth peer descriptors.
Independent peer pin verification and lifetime serialization remain
a pre-run blocker; a manifest boolean is an attestation, not proof.

Verify current and PID 1 host namespace identities, approved kernel,
Ubuntu series and machine/boot identity before entering either
namespace. Open pins with no symlink following; compare device/inode,
verify direct user namespace parent and netns owner via nsfs ioctls.
Enter user namespace first, then network namespace; recheck current
namespace and exact UID/GID maps. On uncertainty stop, never retry.
Close namespace descriptors before role exec; no host namespace
descriptor inherited. The launcher never returns to host namespace
after entry. Every task starts as a separate local process.

## 3. IPv6 configuration — explicit location and ordering

The configure task runs as trusted root **inside the pinned child
user/network namespace**, after the resource identity and all-down,
empty-policy topology are checked, before the initial enforcer is
launched. Its only writes are to the six per-interface procfs files
under /proc/sys/net/ipv6/conf/sl3a_left/ and
/proc/sys/net/ipv6/conf/sl3a_right/:

| Setting | Value | Purpose |
| --- | --- | --- |
| accept_ra | 0 | refuse router advertisements |
| autoconf | 0 | no router-derived addresses |
| accept_redirects | 0 | refuse redirects |
| router_solicitations | 0 | no router solicitation |
| addr_gen_mode | 0 | EUI-64 link-local mode proposed in #104 |
| disable_ipv6 | 0 | preserve IPv6 coverage |

The router settings precede IPv6 enablement; read back each value
and the complete set. Check pinned/down topology before every write
and at end. Never modify all/default, lo, eth0, host forwarding or
management policy. The fixture provisioner must independently apply
the same closed topology/autoconfiguration discipline to both peer
namespaces; this task only configures the two resource veths.
No address is assigned or link raised by the launcher. The initial
enforcer refuses if any setting is missing or differs. A partial
write or failed readback is uncertain; stop, no repair/retry, leave
links down and require independent containment. Successful sysctl
readback is not proof of packet isolation.

The ordinary worker still rejects unexpected link-local metadata;
#104's expected link-local shapes remain unmeasured. The special
readback fixture is a separate fixed task and does not weaken
the normal worker or grant permission to raise a link.
Do not integrate the candidate exception without reviewing actual
kernel evidence. DAD/route form or procfs behavior mismatch fails
or is inconclusive; never disable IPv6 to get a passing test.

## 4. Privilege separation and sandbox

| Task | Identity after entry | Permitted effective privileges |
| --- | --- | --- |
| configure | trusted child-root, short-lived | only fixed per-link sysctl setup in pinned resource; no worker exec |
| enforcer | dedicated mapped non-root UID/GID | child namespace CAP_NET_ADMIN only |
| readback | different mapped non-root UID/GID | child namespace CAP_NET_ADMIN only |
| observer | different mapped non-root UID/GID | no capabilities |
| IPv6 fixture | readback identity, fixed phase | child namespace CAP_NET_ADMIN only |

The role launch drops all other bounding capabilities, clears
ambient, drops supplementary groups, changes all real/effective/
saved UIDs/GIDs, sets exact permitted/effective/inheritable caps
and raises only the required ambient cap to survive exec. Set
NoNewPrivs. Load explicit seccomp rules via libseccomp, verify all
five cap masks, saved IDs, no groups, NoNewPrivs and seccomp mode
before exec. Close all descriptors above stderr; only local
supervisor-owned pipes/files or null stdio permitted. Fixed absolute
interpreter and script arguments; no caller-controlled environment.
The worker independently rechecks its own context after exec.

The proposed seccomp policy denies namespace creation/entry,
mounting, privilege changes, tracing/foreign descriptor acquisition,
BPF, io_uring, module/reboot operations, and socket families other
than netlink. Ordinary process spawning remains necessary for the
fixed ip/nft subprocesses; clone namespace flags are denied and
clone3 returns ENOSYS for libc fallback. Unknown/unloadable rules
fail closed. This is a deny-list defense-in-depth candidate, **not
an exhaustive hostile-code sandbox**. Netlink CAP_NET_ADMIN is
namespace-wide; readback cannot be described as kernel-enforced
read-only. Actual worker and subprocess capabilities, filter
architecture, syscall behavior, filesystem restrictions, trusted
root ownership and procfs namespace semantics must be reviewed on
the approved kernel before run. If unsupported, stop, do not grant
host-wide privileges. No arbitrary binary or RPC endpoint.

## 5. Offline checks and outstanding gates

CI verifies fixed tasks, exact singleton identity mapping, manifest
requirements, fixed sysctl values/order, seccomp rule specification
and hard interlock before any OS action. Tests do not install a
filter, call setns, drop actual capabilities, execute a worker,
or touch a VM. No measurement or privilege evidence claimed.

Remaining preparation blockers:
- Actual dedicated fixture namespace/peer creation, pin lifetime,
  approved local address/neighbor inventory and boot ordering.
- Independent close-only supervisor, process-death/stall handling
  and verified containment, not just a reported demand.
- Independent packet probes, evidence collector, fault orchestration,
  reboot harness and cleanup. Supervisor must own bounded stdio and
  process handles; launcher exec is not lifecycle supervision.
- Local preflight of dependencies, libseccomp/kernel behavior,
  actual mappings, privilege/descriptor confinement, and review
  of the full package, followed by explicit owner run approval.

This PR is item 1 of the four remaining preparation reviews. It
does not claim a complete runnable 3A harness. Next item is the
containment supervisor only after review. No merge, run or further
slice authorized.
