# T5: network incidents from router health (design)

Status: approved by the owner on 2026-12-14 (3 bad reads over 5 minutes to open, 2 good to resolve; overloaded counts; automatic tickets, switchable off; acknowledge only). Built in migration 0043.

## Goal
When a registered router stops answering or runs hot, staff see one incident
for it, can acknowledge it, and get a support ticket linked to it. The ticket
then follows the SLA and escalation rules from T4. This slice only reads data
the system already holds. It adds no router command and makes no router change.

## What it builds on (and its honest limit)
The system keeps one latest observation per router (`isp.router_observations`:
result, CPU, memory, counts, capture time) and derives a health status from it
(unknown, stale, unreachable, degraded, healthy). Observations are produced by
the read-only router manager. Today the scheduler that reads routers on a
timer exists only against the loopback mock and the API never starts it, and
the lab is frozen. So **real incidents will appear only once someone reads real
routers**, which this design does not authorize or cause. Until then the
incident screens say "No router checks are running yet" instead of showing an
empty, falsely reassuring list. Nothing here starts monitoring.

## What counts as an incident
Only timely evidence counts; stale or unknown never opens an incident.
- **Unreachable**: current, timely timeout or unavailable result.
- **Degraded**: current, timely TLS, authentication or invalid-reply failure.
- **Overloaded**: complete read with CPU or memory at or above 85%.

To avoid flapping, an incident **opens after 3 consecutive bad observations
that span at least 5 minutes** and **resolves after 2 consecutive good ones**.
Each observation is counted once (by its id), and only observations captured in the last 10 minutes are counted. The three kinds are separate
incidents per router; at most one open incident per router and kind.

## Storage (migration 0043)
`isp.network_incidents`: `tenant_id`, `id`, `router_id`, `kind`
(`unreachable`, `degraded`, `overloaded`), `state` (`open`, `resolved`),
`opened_at`, `last_seen_at`, `resolved_at`, `bad_count`, `good_count`,
`last_observation_id`, `acknowledged_by`, `acknowledged_at`, `ticket_id`
(nullable, FK to tickets), `ticket_declined` flag. One partial unique index
enforces one open incident per router and kind. Tenant RLS like the other
tables; staff with `routers.read` see them, `routers.manage` may acknowledge.
Incident rows hold no address, fingerprint, credential or error text: only
the router id, kind and counts. The router's name is read from inventory when
shown.

`isp.network_incident_tracker`: per router, the running bad and good counts
and last observation id, so the evaluation is a cheap update and never scans
history (there is none).

## Evaluation
A one-minute tick in the API (same pattern as the SLA tick) reads the latest
observation of each non-retired router, applies the rules above, and opens or
resolves incidents. It uses only database reads and writes. It never opens a
connection to a router. It is bounded (a batch of routers per pass, oldest
check first) and idempotent: re-running changes nothing.

## Ticket link
On open, one ticket is created per incident (source `system`, category
"Connection", priority high for unreachable, normal otherwise, subject and
first message fixed text naming the router and kind, no addresses). It
inherits the SLA clock, so a long outage escalates through T4 without new
code. A narrow worker policy lets the tick insert only `source='system'`
tickets with no customer. Resolving an incident adds a note to its ticket and
does not close it; staff close it. If staff decline the ticket (flag), none is
opened for that incident. An ISP can turn automatic tickets off in Support
settings (default on).

## Screens
- **Network incidents** page under Routers (or a tab): table of open and
  recent incidents (router, kind, since, acknowledged, ticket link), row menu
  with Acknowledge and Open ticket, modals and fixed-message toasts like the
  other pages. Empty state explains that no checks are running yet.
- Routers list: an "Incident" badge on routers with an open incident.
- Dashboard: the Routers card gains "N with incidents".

## Safety and limits
- Read-only: no RouterOS command, no scheduler start, no WireGuard, firewall
  or access change, no lab use, no new dependency.
- No IPs, tokens, credentials, fingerprints or router error text in incident
  rows, tickets, audit details, logs or toasts.
- Audit events: opened, acknowledged, resolved, ticket created (ids only).
- Tests: open after three spanning bad reads and not before, resolve after two
  good, each observation counted once, stale and unknown never open, one open
  per router and kind, ticket created once with the SLA clock, decline and
  turn-off honored, ISP isolation, privacy of incident and ticket text, empty
  state when there are no observations.

## Decisions for the owner
1. Open after 3 bad reads spanning 5 minutes, resolve after 2 good ones: keep?
2. Count Overloaded (CPU or memory at 85% or more) as an incident, or only
   Unreachable and Degraded?
3. Open a ticket automatically (recommended, can be turned off per ISP), or
   incidents only and staff open tickets by hand?
4. Acknowledge only; incidents are never closed by hand (they resolve from
   evidence). Keep?
