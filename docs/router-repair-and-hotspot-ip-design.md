# Repair hotspot and change hotspot IP: design (preview first)

Status: **design for owner review.** No code, migration or router change comes with this document. Both features are
built later on the mock only (see `router-controls-build-plan.md`); the independent security review still comes before
any real router is touched. Backlog items 12 (repair hotspot) and "change hotspot IP".

## Why these two are different from the rest

Every change built so far touches one object (one user, one queue, one name). These two touch the hotspot as a whole:
the hotspot server, its profile, the address and pool it hands out, DHCP and the NAT rule that lets guests reach the
internet. A mistake can cut off every paying guest at once, and some steps cannot be undone by sending the opposite
command. So the rule is not "be careful" but a fixed shape the code cannot skip.

## The fixed shape: read, preview, approve, apply, verify

1. **Read.** Stemic reads the router's current hotspot setup (server, profile, address, pool, DHCP server and network,
   NAT rule) with read-only commands, and counts live hotspot sessions. The result is a *snapshot*, stored with a hash.
2. **Plan.** From the snapshot and the wanted setup, a pure function produces an ordered list of typed changes, each
   marked *add*, *change* or *remove*, with a risk level. Nothing is sent. The same function is the dry run.
3. **Preview.** The owner sees every change in words and a plain count of the effect, for example "42 guests are
   online and will be disconnected" and "the hotspot stops serving for about 20 seconds". Nothing is hidden behind a
   summary. Secrets never appear.
4. **Approve.** Applying needs an owner with MFA and a **preview token** that is bound to the snapshot hash, the router
   revision and the plan. It expires after 10 minutes. If the router changed since the preview (a second read with a
   different hash), the token is refused and a new preview is required. Approval for one preview never carries to another.
5. **Apply.** Through the executor (see `phase-3d-privileged-executor-design.md` and the executor in `isp_routeros`):
   write switches on, locks held, one change at a time, read back after each, stop at the first doubt, no retries.
6. **Verify.** After the last change Stemic reads the setup again and compares it with the plan. The result is
   *verified*, *partly done (stopped at step N)* or *unknown*. It is never reported as success without the read-back.

## Repair hotspot

Purpose: recover a hotspot whose pieces no longer match each other (profile pointing at a missing pool, hotspot server
on the wrong interface, NAT rule gone).

- **Repair, not rebuild.** The plan only *adds what is missing* and *fixes what disagrees with the wanted setup*.
  It never removes the hotspot server, never deletes a profile or user, and never removes DHCP or NAT rules that Stemic
  did not tag. A real "remove and recreate" is out of scope; if the snapshot looks too broken to repair, the preview says
  so and recommends a person fix it, with the snapshot attached.
- **Order matters and is fixed**: address pool, then profile, then address and DHCP network, then DHCP server, then
  hotspot server, then NAT. Each step is only planned when its dependency exists or is planned earlier.
- **Tagged ownership.** Everything Stemic adds carries the tag `stemic-` plus a short kind, so later repairs touch only
  what Stemic owns and never a rule the ISP wrote by hand.
- **Minimum disruption.** Steps that do not disconnect guests are planned first. A step that would drop sessions is
  flagged *disconnects guests*, shown with the live session count, and needs the owner to tick an extra box.

## Change hotspot IP

Purpose: move the hotspot network to a new address range (for example when it clashes with another network).

- **The new range is checked before anything is planned**: private range only, not overlapping any other network on
  the router (read from its addresses and routes), not the management address, at least a /24 with room for the pool.
  The check is a pure function with tests.
- **Everything that depends on the address moves together**, in one plan: the router's own address on the hotspot
  interface, the pool, the DHCP network and server, the hotspot profile's address settings. A partial move is the worst
  outcome, so the plan is a single approved unit and the executor stops at the first doubt.
- **Guests are disconnected by design** (their leases are for the old range). The preview says so with the count.
  Do it outside busy hours; the preview shows the last 7 days' busiest hour from Stemic's own counters.
- **Management reachability is protected.** The plan refuses to touch the interface or address Stemic itself uses to
  reach the router. After applying, the verify step reads the router again over the same management path; if that read
  fails, the result is *unknown*, an alert is raised, and nothing further is sent. The ISP is told to check the router.

## What is stored

A table of *router change runs* (a later migration, with the router page screens): who approved, router, kind
(repair or change IP), the plan as typed change kinds (no values that are secrets), the snapshot hash, the result and a
timestamp. The full previous values of changed items are kept so a person can restore them by hand from the run page.
Passwords, secrets and keys are never stored in a run. The audit holds the run id, kind and result, not the values.

## Rollback

There is no automatic rollback. A half-applied hotspot change that is automatically reversed by more writes can make
things worse, and a lost management path cannot be reversed by the same path at all. Instead: the run page shows each
step done and the previous value, the plan can be re-previewed from the new state (which becomes a repair), and the
router's own safe mode or a person on site remains the last resort. This is stated on the approval screen.

## Failure handling

| Situation | What happens |
|---|---|
| Router unreadable at step 1 | No preview; nothing is sent. |
| Router changed after the preview | Token refused; new preview required. |
| A change is refused by the router | Stop; report the step; no retry; later steps not attempted. |
| No answer to a change | Read the router; if the change is there, continue; if not, stop. Never send it again. |
| Locks or write switches lost mid-run | Stop before the next change. |
| Final read does not match the plan | Result *partly done* or *unknown*; owner alerted. |

## Test plan (mock router first)

- Plan function: missing pieces are added, disagreeing pieces fixed, hand-made rules untouched, nothing removed.
- Range check: overlaps, management address, public ranges, too small, bad pool all refused.
- Preview token: expires, bound to the snapshot, refused after any router change, single use.
- Executor runs with injected faults: refusal mid-plan, silence after applying, router unreadable at verify, locks lost.
- Management-path protection: a plan touching it is refused before any send.
- Audit and stored runs contain no secret or credential (scan test).

## Needed new typed changes (all validated, fixed paths, tagged)

Add or set: address pool, hotspot profile address fields, interface address, DHCP network, DHCP server, hotspot server,
NAT masquerade rule for the hotspot range. Read-only lookups for each. All attribute names are unverified on a real
router and are checked in the lab before any write is enabled.

## Decisions for the owner

1. Repair only adds or fixes (recommended), or may it also remove Stemic-tagged items it added earlier?
2. Preview token lifetime: 10 minutes (recommended) or shorter?
3. Change IP: allow only outside the busiest hour (recommended warning, not a block), or block it then?
4. Should platform staff be able to run these for an ISP, or the ISP owner only (recommended)?
