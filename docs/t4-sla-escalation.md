# T4: support SLA and escalation (design)

Status: approved by the owner on 2026-12-14 (24-hour clock, notify-only escalation, level 2 text to one contact, default targets). Built in migration 0042.

## Goal
Each ticket has response and resolution targets. Staff see which tickets are on
time, close to late or late. A late ticket is escalated once, visibly and
audibly, to the people who can act. Nothing here touches routers or money.

## Targets
Per ISP and per priority (`low`, `normal`, `high`, `urgent`), two targets in
minutes: first response and resolution. Stored in `isp.ticket_sla_policies`
(`tenant_id`, `priority`, `first_response_minutes`, `resolution_minutes`;
primary key tenant and priority; bounds 5 minutes to 90 days; resolution not
shorter than first response). Defaults seeded for every ISP:

| priority | first response | resolution |
|---|---|---|
| urgent | 30 min | 4 h |
| high | 1 h | 8 h |
| normal | 4 h | 24 h |
| low | 8 h | 72 h |

Edited with `tickets.settings` in the existing Support settings page, in a modal
like the others. Every change is audited (priority, old and new minutes only).

## Clock
- **Wall clock, 24 hours a day** in v1. Business hours and holidays are a later
  option; the due dates below are stored, so adding them changes only how a due
  time is computed.
- **Pauses while the ticket is `pending_customer`.** The wait for the customer
  does not count against the ISP. Time spent paused is added to the due times
  when the ticket resumes.
- **Priority change** moves both due times by the difference between the old and
  new priority's targets, so time already paused stays counted.
- **First response** is the existing `first_responded_at` (first public staff
  reply). **Resolution** stops at `resolved_at`. A reopened ticket starts a new
  resolution target from the reopen time.

## Storage (one migration, 0042)
On `isp.tickets`: `first_response_due_at`, `resolution_due_at`, `sla_paused_at`,
`sla_paused_seconds` (default 0), `escalation_level` (0, 1 or 2, default 0),
`escalated_at`. Existing open tickets are backfilled from their creation time
with the ISP defaults. The state shown to staff (`ok`, `at_risk` when less than
20% of the target is left, `breached`, `paused`, `met`) is computed when
listing, never stored, so it cannot go stale. Indexes on open tickets by due
time keep the escalation scan cheap.

## Escalation
A background tick in the API every five minutes (same pattern as the existing cleanup tick) finds
open tickets whose due time has passed and whose `escalation_level` is behind:
- **Level 1** at the first breach: a ticket event `sla_breached` (system), the
  and the ticket is flagged in the list and first on the dashboard "needs
  attention" panel. (The app has no notification inbox yet, so there is no
  separate in-app notice; the flag and the timeline event are the signal.)
- **Level 2** when the ticket is a full target length past due: second event
  `escalated`, and an SMS to the ISP's escalation contact if one is set.
Each level is applied at most once per ticket (conditional update on the
level), so a restarted or doubled tick cannot repeat a notice. Escalation never
changes the assignee, priority or status by itself.

The text goes through the ISP's existing SMS queue (its own provider login, daily
cap and sender), one short fixed message with the ticket number only, no
customer name, phone or ticket text. It is queued only when the ISP has SMS
switched on and a contact set; otherwise the ticket event is still recorded. It
never uses the public support budget.

## Screens
- Tickets list: an SLA column (badge: On time, Due soon, Late, Paused) and a
  "Late" filter. Ticket page: both targets with time left or time over.
- Dashboard: the existing attention list puts late tickets first and the card
  shows a late count.
- Support settings: SLA targets and the escalation contact.
- Report: CSV `GET /reports/export/sla` (ticket number, priority, category,
  created, first response, resolved, both targets, met or missed). No subject,
  message, name or phone, formula-safe like the other exports.

## Permissions
`tickets.read` sees SLA state; `tickets.settings` edits targets and the
contact; the SLA report needs `tickets.read` and `reports.read`.

## Limits and safety
- No retries of anything financial (not involved). Notices are idempotent by
  level. No secrets, phone numbers or message bodies in logs or audit details.
- Platform staff see no SLA data from an ISP outside the audited support view.
- Tests: due-time maths per priority, pause and resume, priority change,
  reopen, level applied once under two concurrent ticks, SMS skipped without
  budget, isolation between ISPs, CSV privacy.

## Decisions for the owner
1. Default targets above, or different numbers?
2. 24-hour clock in v1 (recommended), or business hours from the start?
3. Level 2 SMS to one escalation contact, or none in v1?
4. Escalation only notifies (recommended); never auto-reassigns or raises priority.
