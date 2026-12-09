# Phase 3D.2B.35 — R07–R09/R11 external containment

**Preparation only. No execution approval.** Base 81af169, schema
34. All eleven earlier execution switches plus the external owner
switch remain False. No VM connection, software installation, unit
installation, signal, cgroup write, namespace entry, packet capture,
root dry run or 3B/3C. Owner self-review is still the explicit
independence exception.

## R07/R11: independent close and drain

The external owner candidate is separate from the watched
supervisor. A gated poll step checks the independently bound
supervisor pidfd and monotonic heartbeat and polls the independent
readback child even without new frames. Witness failure/expiry,
readback fault, supervisor exit/stall, uncertainty and operator
stop invoke the same latched close/drain path. The supervisor emits
a separate liveness heartbeat, never firewall proof. The pure
heartbeat validator rejects replay, unexpected event or stale
timestamp. Proposed heartbeat timeout is eight seconds, including
startup; not a measured guarantee. Waiting for startup is not
permission.

The owner factory binds fixed peer-close and fixed cgroup-drain
operations. It tries each approved peer independently; a bad
pin cannot skip the other. Existing supervisor pin acquisition
has the same independent behaviour. A failed latch or unknown
ACK remains uncertain. A missing or unverified peer identity:
**isolation unverified, use the console**. Never guess a target.
Close attempts precede descendant termination; terminate activity
even if isolation is uncertain, but do not release pins or
claim successful teardown. A separate verified drain callback
is required after cgroup emptiness. No automatic restart, recovery,
link-up or traffic grant.

This is not a complete external daemon. The trusted final adapter
must create and authenticate exact children, own the heartbeat
pipe (bounded reads, sole writer, PID identity, boot and generation),
bind the independent reader, witness and retention, and drive
poll_step continuously. The independent owner needs its own
liveness/console fallback. Exceptions or lost control must invoke
the close-only stop path; no software-only guarantee during whole
VM or kernel scheduler failure. No standalone live entrypoint
or systemd installation exists in this PR.

## R09: scoped peer actuator

The peer actuator enters the verified child user namespace before
the exact peer netns. It checks the singleton maps using the
existing launcher. It clears supplementary groups, drops all
bounding and other capability sets except child-scoped
CAP_NET_ADMIN for the writer, clears ambient capabilities, sets
NoNewPrivs, closes unrelated descriptors and installs a distinct
default-deny in-process actuator filter. The separate readback
child drops every capability. Both verify IDs, capability sets,
seccomp state, current namespaces and descriptor inventory.
The filter permits only route-netlink raw sockets with enumerated
flags, no exec, process spawning, namespace switch, ioctl or
privilege changes. No application or worker filter is widened.
Only the existing fixed IFF_UP-clearing request is used. A
separate child readback is still required, not just the ACK.

These children are trusted root in the child user namespace,
not hostile-code-safe processes. Seccomp cannot constrain the
netlink payload itself; CAP_NET_ADMIN can modify more than
IFF_UP within the scoped namespace. The fixed code and pinned
target, no other handles and exclusive lifecycle ownership
are essential. The initial root owner retains necessary
lifecycle authority; the existing provisioner FD-bound NSID
query helper still requires privilege/descriptor review. The
actuator is a candidate, not evidence of actual capability
drop or syscall compatibility. A separately authorized dry run
must measure both roles and the NSID helper; do not retain host
authority in actuator children or broaden a filter to get a pass.
The two peers are still sequential; parallel closure and measured
timing remain required before 3C (R12).

## R08: dedicated cgroup v2 and systemd review specification

Proposed root-owned unit arrangement, review only:

| Unit | Required design |
| --- | --- |
| stemic-3a-fixture.service | User=root, Group=root, Type=exec, Restart=no, Delegate=no, KillMode=control-group, dedicated system.slice cgroup, no Install enablement |
| Independent owner service | Root-owned separate unit/cgroup; no automatic restart; establish owner and pins before fixture admission; never inside fixture subtree |
| Separate close-only stop hook/service | Run outside fixture subtree, exact protected boot-bound approval/manifest, fixed close and drain only; independent of supervisor PID; no grant or restart |

No deployable unit files are shipped: final reviewed entrypoints
and dependency ordering are not yet implemented. The systemd
owner must coordinate ordinary stop with close-before-drain.
Unexpected worker death and systemd stop/failure must still
trigger the separate close-only mechanism. ExecStopPost by
itself is not sufficient: it can occur after termination and
may be in the killed cgroup. Review the exact service dependencies,
stop ordering, watchdog and failure hook under separate authority
before installing any unit. A stale boot record or missing
identity never authorizes guessed cleanup. No auto-start on boot.

The FixedGroup candidate uses the fixed
/sys/fs/cgroup/system.slice/stemic-3a-fixture.service target,
checks root context, cgroup namespace and membership, protected
directory identity and a retained directory FD. It uses only
that subtree's cgroup.kill and independently checks cgroup.events
populated state with a bounded wait. No arbitrary PID/group path,
no process-name matching. A vanished or replaced group is
uncertain; no blind retry. A populated=0 sample is not complete
drain proof: verify actual cgroup2 mount, membership of every
worker and descendant, no escape/delegation, direct reaping,
absence of outstanding operations or namespace holders, and
independent descriptor/process inventory. Final owner binding and
whole-tree verification are still open. Cgroup lifecycle and
kernel compatibility require target dry-run evidence.

## Carry forward #112 and previous reviews

1. Measure IPv6 multicast/neighbour background traffic during the
   separately approved dry run. Unexpected capture frames remain
   inconclusive. If needed, review separately counted noise;
   never silently discard it to produce a pass.
2. Preflight must pin the installed strace version and digest
   (and protected path), along with the exact approved dependencies.
   If absent, stop; installation needs separate owner approval.
   Nothing installs strace or any package now.
3. The owner dispatch candidate now connects actual close/drain
   adapters to witness/readback and supervisor demands; real
   independently owned polling, witness/tracer launch, evidence
   retention and full provenance still require integration.
4. Verify SO_NETNS_COOKIE and packet-statistics behaviour on the
   approved kernel; measure reader startup/sample/gap and supervisor
   timeouts and close bounds. No asserted timing proof.
5. Down-interface address/route/neighbour setup and persistence
   across link-up remain dry-run questions. Verify actual topology,
   static neighbours, DAD, forwarding and complete routing/offload
   inventory before traffic. No fallback firewall allowance.
6. Refresh approval digests for every changed reviewed file,
   including supervisor, launcher, external_containment_sha256,
   witness_sha256, readback_stream_sha256, fixture_network_sha256
   and fault_lifecycle_sha256. Verify exact installed bytes and
   approved commit, never treat digest refresh as authorization.
7. Previous-boot approval files under /etc survive reboot; refuse
   or remove them in the final reviewed runtime harness. No
   snapshot restore, auto-recovery or automatic permission.

## Remaining boundary

R07/R08/R09/R11 now have scoped actuator, independent owner
dispatch and cgroup candidates plus a systemd design. Actual
external process/pipe creation, verified systemd service/stop
wiring, complete drain proof and real kernel evidence are OPEN.
The pending R06/R13 acquisition/retention and R04 controlled
link-up adapters must also be completed before any run approval.
The final runtime slice cannot start until follow-ups 1–4 are
reviewed and merged. Split it into smaller integration reviews
if required; do not conflate offline model results with real
proof. All R01–R17 gates continue to apply.

Offline tests cover all demand types, ordering close before
drain, uncertainty, verified other peer after bad pin, heartbeat
replay, mocked actual poll dispatch, cgroup event parsing, scoped
socket policy and hard interlocks. No actual systemd or cgroup
operations, signals, sockets or privileged action in CI.
