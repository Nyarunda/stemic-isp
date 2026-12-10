# Phase 3D.2B.40 — 5C1 down-network readback and pre-link review

Preparation only. Base 75d3305, schema 34, migration 0035 unused.
All sixteen earlier execution switches and the new network readback
switch remain False. No VM connection, installation, service start,
daemon reload, capture, trace, link mutation, root dry run, reboot,
teardown, 3B or 3C. Owner self-review remains the explicit independence
exception.

## Split of 5C

This first review slice prepares the down-state inventory validator
and readiness checks before adding an acquisition adapter. It cannot
raise an interface, even if its switch is changed. No link-up
executor, arbitrary action callback, packet socket creation or tracer
launch is introduced. A passed review is not a traffic grant.

### Network inventory

The fixed read-only query catalogue covers all five pinned synthetic
namespaces: detailed links, addresses, both families of all routing
tables, policy rules, neighbours and exact planned sysctls. It also
lists qdisc/filter and offload inspection queries for later integration.
It is a catalogue, not a command dispatcher.

The down-state validator requires exact interface inventory, no UP or
LOWER_UP, expected MAC/ifindex, no master/XDP marker, exact synthetic
addresses, permanent neighbours, DAD/forwarding configuration and
standard policy rules. All four opposite-peer explicit host routes
must be present, using the exact gateway, interface and onlink flag.
Unexpected routes, default routes, dynamic neighbours and extra
interfaces fail closed. Kernel-generated connected/local/broadcast
forms are narrowly enumerated as possible while down; their absence
is not proof that routes are usable. Missing explicit host routes
fail closed, even if the target kernel rejects adding them while down.

The actual iproute2 JSON representation, kernel-generated metadata and
route persistence are untested candidates. Verify actual down-interface
route/neighbor setup, all six interfaces, DAD and link-local behavior,
then repeat full readback after every eventual controlled transition.
A failed route or neighbour lookup must never count as packet denial.
Do not raise links to work around a failed down-state setup.

Actual independent scoped acquisition, reciprocal FD-bound pin
identity checks, tc/offload validation, exact complete up-state
inventory and authenticated binding to firewall evidence remain OPEN.
The pure validator accepts supplied inventory only and does not prove
its origin. No live read-only launcher or command execution is added
in this slice. Never treat the catalogue as root shell instructions.

### Pre-link review

The offline conjunction requires existing independent-reader and
external-owner claims bound to the same boot and generation, with
fresh guard/monitor and inventory timestamps, plus a down-phase closed
firewall sample. Proposed freshness is one second, including the
sample start time, not only its completion. These are not authenticated
observations. The gated live-dependency candidate forces ServiceMonitor
to recheck the anchor, guard, owner and fallback, polls the supervisor
and independent readback, requires current heartbeat, monitor and
down-phase reader evidence, and dispatches containment on failure.
Neither helper returns authority or a lease.

The one-second freshness proposal may be infeasible on the target
VM; sequential systemctl reads can exceed even the eight-second
watchdog. Measure rather than silently widen the gate. The real
readback, inventory and lifecycle claims must be acquired and bound
together under exclusive ownership before any future link action.
A prelink checkpoint is not a multi-action lease. Serialize each
transition against independent close and recheck all relevant evidence
and carrier after it. No resource ACCEPT rule. Owner/fallback close
serialization and actual watchdog coverage are still blockers.

### IPv6 witness noise

The existing strict witness still treats any unexpected frame as
inconclusive. A narrow diagnostic identifies a plausible direct
ICMPv6 control header (MLD or neighbour/router discovery), using the
same namespace/interface metadata. It reports only
ipv6_control_noise_inconclusive, without exposing addresses or raw
packets. It does not validate ICMPv6, accept a frame, skip a frame,
or alter exact hook-counter attribution. Extension-header noise
remains generic unexpected traffic. This diagnostic is not a complete
noise measurement; measure background traffic on the actual approved
fixture in a separately authorized dry run. If necessary, review a
separate explicit accounting rule; never silently filter noise.

## Remaining slices and gates

5C2: scoped independently owned packet descriptor acquisition and
direct-child trace launch, actual network collector and complete
down/up policy inventory. Pin strace path/version/digest and require
separate approval for any installation. Do not broaden ordinary
probe/worker capabilities. Verify kernel cookie, packet statistics
and witness window behavior.

5C3: serialized controlled link-up adapter only after acquisition,
owner/guard/fallback and independent readback are complete and
reviewed. Force fresh checks per action; no execution approval
or actual link-up in these preparation PRs.

5D: fault orchestration, previous-boot approval refusal/removal,
verified resource/control teardown and root dry-run protocol.
DrainInspector.verify remains unconditionally False until complete
independent kernel-reference and process drain proof is reviewed.
No permission to release pins based on visible process absence.

All #117 and earlier review notes remain mandatory: measure systemctl
and fsync latency against watchdog margin; define and test containment
serialization; pin libsystemd provenance, version and digest; measure
systemd cgroup.procs ownership and failure-hook behavior; verify
scoped actuator and NSID helper confinement; verify down-interface
routes, DAD, static neighbours and persistence; measure IPv6 noise;
test kernel cookies/statistics and timing; verify reboot/management/
unrelated controls and full kernel-reference drain. If identity cannot
be verified: **isolation unverified, use the console**; attempt the
other verified peer. Parallel closure and measured timing before 3C.

The digest registry now includes network_readback_sha256: seventeen
runtime modules and four units. Candidate network_readback_reviewed
is False. Refresh all digests for the exact reviewed commit and
installed bytes; no digest refresh grants execution.

Offline regression tests exercise exact down-state inventory, missing
routes, extra rules/addresses/neighbours, fixed query catalogue, stale
or wrong-generation readiness, mocked guard loss containment, strict
IPv6 noise handling and hard gates. No real command, packet or VM
operation is performed. Green CI does not prove kernel behavior.
