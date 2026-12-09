# Phase 3D.2B.26 — IPv6 link-local real-kernel fixture

**Preparation only; execution blocked.** Main cdcf9e0, schema 34.
PR #103 is merged. Both worker and new fixture execution interlocks
remain False. No laboratory run, VM access, firewall modification,
namespace provisioning, sysctl write, packet transmission, migration
or implementation of 3B/3C. This is the first of five separately
reviewed 3A preparation items.

## Decision for review

Keep IPv6 enabled on the isolated synthetic lab links. Allow only
narrowly scoped kernel-generated link-local address/route metadata
on the two pinned resource veths, subject to real-kernel evidence
and a later reviewed integration change. Do not disable IPv6 to
make topology validation pass; 3A's accepted scope includes IPv6.
No change to the management interface or its IPv6 configuration.

The current worker intentionally rejects link-local metadata. Do
not weaken it until the fixture has been run under separate
authorization and the exact target-kernel observations reviewed.
The candidate exception is not a firewall allowance: all three
inet hooks retain unconditional DROP including link-local traffic,
router advertisements, neighbor discovery, and established flows.

Linux documents automatic link-local generation controlled by
addr_gen_mode, separately from disable_ipv6 and router advertisement
autoconfiguration. See the upstream [IPv6 sysctl documentation](
https://www.kernel.org/doc/html/latest/networking/ip-sysctl.html).
This is background, not a measurement of the approved Ubuntu kernel.
Proposed resource veth settings: disable_ipv6=0, addr_gen_mode=0
(EUI-64), accept_ra=0, autoconf=0, accept_redirects=0,
router_solicitations=0. Record effective settings rather than
assume defaults. Exact link-local address, route table, flags,
DAD behavior and iproute2 JSON representation are empirical
questions on kernel 6.8.0-155-generic and nftables v1.0.9.

## Future fixture protocol (not authorized to run)

A separately reviewed launcher must pin actual resource and peer
namespace identities and establish isolation, closed policy and
independent containment before any collection. The readback process
runs as the existing scoped non-root role; no host capability or
arbitrary namespace selection. Both hard interlocks must remain
until the complete preparation and run approval are reviewed.
A local manifest alone is insufficient. Bind the approved fixture
digest and explicit fixture authorization to the same boot/VM and
reviewed launcher record. No approved manifest is shipped.

1. In a fresh disposable resource namespace, all interfaces down,
   verify the fixed closed nftables policy. Collect the down sample.
2. Only in a future authorized run, the reviewed launcher raises
   the isolated synthetic links after independent closed readback.
   Supply the approved static synthetic IPv6 addresses and
   neighbors. Wait for a bounded, stable address state; if DAD
   fails or remains tentative, mark inconclusive, do not loosen
   the firewall. No packet allowance or automatic configuration
   from a router. Collect the up sample.
3. Collect complete local links, addresses, IPv4/IPv6 routes in
   all tables, policy-routing rules, selected per-link IPv6
   sysctls, and complete nftables inventory before and after.
   Check pinned resource identity and repeat the observation.
   The fixture performs fixed read-only commands and reads sysctls;
   it does not change any state. Unknown/incomplete observations
   demand containment. A stable repeated inventory is not proof
   that no transient mutation occurred.
4. Retain raw observations locally for the reviewer with the exact
   version/run/phase and fault record; exported event is redacted
   counts only, marked owner self-review and not traffic proof.
   The operator must preserve local raw observations via the
   reviewed launcher/evidence collector; this reader itself does
   not persist them. Independent packet probes remain a separate
   preparation item. Verify management/unrelated controls and
   close/disconnect via the independent supervisor.

## Candidate narrow validation

Down: no link-local metadata on either resource veth.
Up: require exactly one non-tentative, non-failed fe80::/64 link
address per pinned veth, exactly one kernel-origin on-device main
prefix route and one local /128 route matching that address.
Require a separate synthetic IPv6 address on each veth. Reject
other fe80::/10 ranges, mismatched /128 routes, extra routes,
unexpected interface, wrong table/type, router-learned routes,
gateway, encapsulation, multipath, source-specific route, policy
routing deviation, default route, IPv6 disablement and autonomous
router configuration. Ordinary addresses/routes still pass the
existing strict topology validator. No blanket acceptance of
link-local ranges. These exact expected forms are deliberately
strict hypotheses; actual kernel output may differ, in which
case stop, record the discrepancy and review the validator rather
than calling an unexpected result a success. No assumption that
route metadata proves physical peer topology or isolation.

Offline tests construct synthetic down/up inventory and negative
cases only. No real-kernel execution in CI. Real fixture result:
**not run; no measured target-kernel evidence**.

## Owner pre-run update

Provider firewall is owner-confirmed applied to the lab VM only,
SSH port 22 restricted to operator IP, all other inbound dropped;
not applied to production. Actual SSH reachability from the
operator's PC has not been verified here. Key-only SSH, VNC off
outside use, explicit run approval and complete privilege,
containment, probe and reboot preparation remain pending.
Owner self-review exception remains; no separate independent
reviewer nominated. Do not record server IPs or credentials.

## Sequencing

Item 1 (this draft) is for review first. Item 2 reviewed launcher,
item 3 containment supervisor, item 4 packet-probe/evidence
collector, item 5 fault orchestration/reboot harness each require
their own draft review. No next item or run follows automatically
from this PR. No actual host or kernel changes made.
