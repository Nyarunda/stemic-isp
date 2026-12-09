# Phase 3D.2B.25 — 3A closed-only preparation for review

**PREPARE ONLY. EXECUTION BLOCKED.** Owner decision of 2026-12-09
authorizes preparing a 3A implementation PR, not merging it or executing
any part on the VM. No 3B/3C/rung 4, live device, real network
integration, payment, TLS/RADIUS, activation, migration or production
work. Base main 3bfa35b; schema 34. This review package is not a
run-ready laboratory. The worker has a hard preparation interlock.

## Approved baseline (owner-reported, not independently inspected)

| Item | Owner decision |
| --- | --- |
| Dedicated VM | Contabo EU, stemic-lab-disposable, new 2026-12-09, not the hub or an existing server |
| Plan | Cloud VPS 4 (2026), 4 vCPU, 8 GB RAM, 100 GB disk |
| OS | Ubuntu 24.04.5 LTS |
| Kernel / nftables | 6.8.0-155-generic / v1.0.9 |
| Memory | 7941 MB, no swap |
| Initial interfaces | lo, eth0; eth0 is management only |
| Snapshots / auto-backup | Off; no snapshot/restore during tests |
| Independent management | VNC login confirmed by owner; disabled outside use |
| Operator | Owner, as named in the local owner decision record |
| Independent reviewer | Owner self-review; no separate reviewer nominated |

**Independence exception:** the operator and reviewer are the same
person. Every sign-off, result manifest and evidence event must say
owner self-review, not independently reviewed. Claude and ChatGPT may
inspect paperwork/logs, not act as an independent human reviewer.
Before 3C, owner nominates a distinct reviewer or explicitly re-accepts
the weakened safeguard. The operator name is retained in the local
decision record rather than repeated in this public repository.
Never commit the server IP, login, key, machine/boot ID or local run
approval file. A kernel/nftables change requires re-approval.

## Required before run — checklist, all presently unverified here

- Explicit owner run approval bound to reviewed commit and this VM,
  after a complete reviewed launcher/containment/probe package exists.
  Merely creating a marker file or merging code is not approval.
- Provider firewall inbound SSH restricted to operator IP only,
  key-only SSH verified, out-of-band console access verified. Keep VNC
  off outside use. No management changes by the lab workers.
- Record actual OS/package/kernel versions, filesystem and mount
  options locally, root-owned code/dependency digests, boot identity,
  VM identity, process UID/GID mapping and namespace identities. Compare
  with owner baseline; on drift stop for re-approval.
- eth0 and its IPv4/IPv6 connectivity are management only. No veth
  peer, bridge, route, namespace sharing or forwarding path to eth0
  from any synthetic fixture. No public test traffic/DNS/Internet
  access; acquire reviewed dependencies before test isolation.
- Confirm snapshots/backups off, no restore throughout experiment.
  No other workload on the VM. Confirm positive management access
  independent of the test resource and ability to stop VM at console.
- Verify root-controlled code, exact capability/descriptor boundaries
  and all peer topology with pinned namespace FDs, not labels. Do not
  grant initial user-namespace CAP_NET_ADMIN to a worker as a workaround.
- Complete the remaining preparation items in section 7. All
  approvals are local; no secrets, addresses, identities or raw
  provider evidence in GitHub Actions.

The SSH management exception is not a route for experiments. The
provisioner must never move eth0 or change host firewall, forwarding,
SSH or management routes. A failed prerequisite stops the lab.

## 1. Candidate implementation

scripts/lab/closed_only_3a.py contains three mutually distinct worker
roles. The entry point stops before reading a local approval record
or issuing an OS command: EXECUTION_READY is False. No CLI override.
Importing the module for offline tests performs no network or
privileged operation. Removing the interlock requires a later
reviewed completion change; even then explicit run authorization
is mandatory. No automatic deployment or service registration.

The future worker checks exact pinned kernel/Ubuntu series, machine
and boot identity, reviewed worker SHA-256, owner attestations,
non-root per-role UID/GID and host mapping, saved IDs, capability
sets, no-new-privileges, presence of a seccomp filter, descriptors,
and resource user/network namespace identity including NS_GET_USERNS.
A seccomp presence flag is NOT evidence of a correct filter; its
actual policy and launcher must be reviewed separately. The local
approval record is an operator-controlled guard, not authentication
of chat approval, provider restrictions or physical host identity.

The fixed baseline is a single nftables inet table, three base filter
chains (input, output, forward), default DROP and one unconditional
counter/drop rule per chain. It has no accept rules, grant path,
conntrack exception, timeout, generic mutation or deletion. IPv4
and IPv6 share the same default-deny hooks. Refuse nonempty policy;
never flush or adopt unexpected objects. Initial installation only
with all pinned links down. Enforcer stays a separate process with
no subsequent writes. Its acknowledgment is not evidence of closure.

The readback role performs two complete JSON policy inventories,
compares expected exact table/chains/hook priority/drop rules and
nondecreasing counters, and checks topology before and after.
Reject additional objects, unknown chain layout, non-drop rules,
missing counters, duplicate JSON keys, unexpected interfaces or
routes. Readback is structural evidence only; traffic proof must be
independently collected. There is no success label for a full test.

The observer is read-only, checks synthetic topology at 250 ms
intervals, reports a containment demand and exits on mismatch or
uncertainty. It does not close a link, and its scheduling interval
is not a measured detection bound. Loss/stall of the observer must
be handled by the independent supervisor in the completed harness.
Any command failure/timeout is uncertain; no retry or repair.
Evidence emits fixed causes, monotonic capture and redacted counters;
raw command output/errors or local manifest never emitted.

## 2. Concrete privilege list — proposal for review

| Role | Proposed OS privileges | Explicit exclusions |
| --- | --- | --- |
| Root operator / fixed provisioner | initial-namespace root only for approved lifecycle and fixture setup, pin descriptors, inspect isolation, launch roles | no arbitrary RPC, no host firewall/eth0 mutation, no grant policy |
| Enforcer | unique non-root host and child UID/GID; CAP_NET_ADMIN only in child user namespace owning resource netns; all five cap sets exactly bit 12 | no initial namespace admin, CAP_SYS_ADMIN, CAP_NET_RAW, other namespace handles, raw command input, reopen |
| Readback | different non-root UID/GID; same scoped CAP_NET_ADMIN for fixed full netlink dump | not kernel-enforced read-only; no mutation code path, no inherited enforcer descriptor |
| Observer | different non-root UID/GID, all five capability sets zero | no firewall write/readback authority, no network sockets except reviewed local netlink observation |
| Probe endpoints (not implemented) | distinct non-root UIDs; zero caps; fixed synthetic UDP/TCP flows only | no raw socket or management route |
| Independent containment supervisor (not implemented) | separate operator-controlled process outside resource; minimal fixed peer-link close and process-reap authority | no grant/reopen, no generic shell/IPC, no dependence on observer/enforcer/DB |
| Coordinator / helper | absent in 3A | no epoch, effect, real authority or credentials |

Root-controlled launcher must create a dedicated child user namespace
with root mapping to trusted host root and separate nonzero mapped
role identities, plus resource netns owned by that child user
namespace. Provisioning root is trusted; this is not protection from
malicious host root. Non-root roles must have no supplementary groups,
saved privilege or inherited descriptors besides bounded approved
stdio. NoNewPrivs and a reviewed seccomp policy deny namespace
creation/entry, unnecessary address families and privilege elevation.
Exact policy/launcher implementation is not yet delivered. Verify
effective caps of executed child commands as well as Python workers.
Readback's netlink capability can mutate the resource in principle;
its fixed code path and trusted operator boundary matter. Do not
describe it as a kernel-enforced read-only role.

Linux user-namespace capability semantics reference:
[man7 user_namespaces(7)](https://man7.org/linux/man-pages/man7/user_namespaces.7.html).
This is a design dependency, not evidence of support on the approved VM.

## 3. Fixed topology for review

- Resource: isolated user-owned network namespace with lo and exactly
  two veth interfaces, sl3a_left and sl3a_right. Both peer ends go
  to distinct, pinned synthetic endpoint namespaces, never host eth0.
- Left link: documentation-only IPv4 192.0.2.0/30, IPv6
  2001:db8:1::/64. Right: 198.51.100.0/30, 2001:db8:2::/64.
  Exact endpoint addresses, static neighbor entries and per-peer
  routes are part of the later reviewed fixture. No default route,
  external gateway, policy-routing diversion, bridge, XDP/tc bypass
  or offload. For IPv6, configure approved explicit synthetic
  addresses without unapproved link-local paths. A failed topology
  check is not repaired.
- Separate unrelated synthetic control path has its own namespace
  and never traverses resource. The only permit/positive control
  traffic is outside the resource namespace; no resource allow rule.
- Root provisioner confirms actual peer FDs/identity, addresses,
  routing rules, offload, forwarding and absence of escape paths
  from *all* fixture namespaces. Current worker checks only local
  interface identity, address prefixes and route inventory; it does
  not prove peer topology or absence of all alternate data paths.
- Bring links up only after independently confirmed closed baseline.
  A later reviewed fixture must make boot/reboot fail-closed:
  no persistent open state, no autostart links before readback,
  no reuse of boot-bound approval. No boot service is installed here.

## 4. Local approval record shape (not generated)

Root-owned protected /etc/stemic-lab/3a-run-approved.json, regular
single-link file, bounded size, non-writable by roles; parent
directory root-controlled. It binds scope 3A_CLOSED_ONLY, explicit
run_authorized, owner_self_review, reviewed_commit and worker_sha256,
VM machine_id and boot_id, host/resource user/net namespace
device/inode pairs, role UID/GID/host UID and exact synthetic link/
peer indexes and namespace IDs. Attestations: provider SSH restricted,
key-only SSH, console available, VNC disabled outside use, snapshots
and backups off, no snapshot restore, management-only eth0, topology
reviewed, containment ready, launcher reviewed. No real values or
example approved record shipped. Actual owner run approval and
independently collected evidence must precede creating a real record.
No runtime component creates or updates it. It is never committed.
A root marker cannot replace privilege/containment proof.

## 5. Required lab acceptance cases (unexecuted)

| Case | Required independent observation |
| --- | --- |
| Clean boot, reboot, missing/corrupt baseline | paths down until verified closed; no old boot approval reused |
| Exact default-deny inventory | full readback + policy and counter observations for all hooks |
| IPv4/IPv6 input, output, forward in both directions | attempted packets independently observed, relevant drop counter advances, no delivery |
| Unrelated and management positive controls before/during/after each fault | actual usable connection and delivered synthetic controls |
| Observer death, stall, disconnect | independent supervisor contains, no reopen |
| Enforcer death/stall | kernel default-deny stays present, supervisor verifies or independently contains |
| Unexpected interface/identity or policy change | reject, disconnect only synthetic transit, no blind repair |
| Uncertain write/partial dump | demand containment, no retry, independently verify isolation |
| Incorrect role/capability/descriptor or namespace | refused before any policy write |
| Abrupt reboot | closed baseline before usable links; no prior authority |

Traffic methodology must prove that a probe could deliver on its
separate positive-control path. For denied cases, observe attempted
traffic at the correct interface and corresponding drop counter
advance; an absent packet, failed routing, absent receiver or broken
probe is not evidence. Static synthetic neighbors and correct
forwarding are necessary to exercise the IP hooks without ARP/NDP
failure masquerading as a firewall success. No allow rule in resource
even for calibration. Each direction/family/hook needs individual
coverage, independent readback and positive controls. Record exact
run, versions, fault, counters and redacted outcome. Inconclusive
fails gate. Thirty independent clean repetitions bound per-case
failure probability only to about 9.5% at one-sided 95% confidence
under binomial assumptions; no reliability guarantee.

## 6. Offline CI and review scope

Only pure parser/topology/approval/interlock fixtures run in CI.
No worker execution, provisioning, namespace entry, nftables, SSH,
network packet probes, privileged test, VM access or fault injection.
Existing seven standard checks remain. No change to Rust model,
runtime, migration, actual role grants or production configuration.

## 7. Explicit remaining preparation blockers

This PR implements the closed-policy worker candidate, independent
readback validation and offline negative tests, **not a complete
3A executable harness**. Before any run approval, a follow-up
review must supply and inspect:
1. Exact root-controlled fixture/role launcher, child user namespace
   mapping, effective privilege and seccomp/descriptor enforcement.
2. Independent close-only containment/lifecycle supervisor, pinned
   peer link handling and process death/stall handling, including
   operator emergency stop and tested cleanup.
3. Independent synthetic probe/counter evidence collector, positive
   controls, fault orchestration and boot/reboot closed ordering.
4. Actual VM preflight and owner sign-off on the completed package.

These are safety blockers, not optional runtime assumptions. Keep
the execution interlock until the complete preparation is reviewed.
Do not launch this candidate on the VM, even with a local approval
file. No automatic continuation to 3B (inert synthetic log target),
3C (timed allowance), target-specific proof or live work.

Sign-off placeholders (local record only):
- Operator: owner — pending.
- Reviewer: owner self-review — independence exception acknowledged;
  pending review, not independent validation.
- Explicit owner run approval: NOT GIVEN.
