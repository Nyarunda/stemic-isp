# Roadmap 19: pilot readiness (design for approval)

Status: design only. No code or migration until approved.

## Goal
Let OxyWiFi's owner and Stemic staff see, in one place, what is ready and what still blocks a real pilot, and prove with tests that money and customer data behave correctly before anyone is charged. Nothing here touches a router, the lab, or live Safaricom.

## Limits that stay in force
Lab frozen; router changes not authorized; M-Pesa sandbox only (`PRODUCTION_CONTRACT_VERIFIED` stays `false`); no new dependency; no secrets, numbers or message text in logs or toasts.

## Parts

### 1. Go-live checklist page (ISP side, read-only)
`GET /readiness` and a "Go-live checklist" page under Settings. Every item is computed from existing data, shown as Ready / Needs attention / Blocked, with a link to where it is fixed:
- Organisation: owner and at least two staff, support team roles set.
- Plans: at least one active plan and one voucher batch or portal pass.
- Payments: M-Pesa settings saved for sandbox; production shown as **Blocked: not authorized** (never switchable here).
- SMS: sender configured, budget above 0, SMS enabled.
- Support: response targets set, escalation contact set, categories present.
- Network: routers in the inventory, and whether checks are running (ties to T5). Router control is shown as **Blocked: pending lab review**.
- Customers: at least one customer, no customers without a phone number.
The page states a plain overall line ("Ready for a sandbox pilot" or "N items to fix"). It cannot go further than sandbox, by design.

### 2. Platform view (deferred)
Not built in step 2: it needs a per-ISP scan across tenants under platform scope, which deserves its own review. The ISP-side checklist ships first.

A "Pilot readiness" card on Platform overview: per ISP, the count of items needing attention, so Stemic staff can see who is stuck. Counts only; no customer data.

### 3. Money-correctness tests (the critical part)
Integration tests that fail the build if any of these regress, all against the sandbox mock:
- The same M-Pesa callback delivered twice credits once.
- A callback after a voucher/pass was already paid, an out-of-order callback, and an amount mismatch each end in a safe, visible state, never a double credit.
- A reconciliation run after a lost callback allocates exactly once.
- Totals on Reports, CSV export and the dashboard agree for one seeded set of payments (VAT-inclusive, whole shillings).
- One ISP can never see or alter another ISP's payments (extends the existing isolation tests).

### 4. Pilot runbook (docs)
`docs/pilot-runbook.md`: day-before checks, who does what on launch day, what to do when SMS or M-Pesa stalls, daily review (reports, late tickets, incidents), and the exact owner decisions still open (production activation, router control, erasure policy, SMS budgets). Written for Ezra and OxyWiFi staff, plain language.

## Out of scope
Router enable/suspend engine, live M-Pesa, real SMS sending, any lab step. These stay blocked on the owner and the independent lab security review.

## Proposed order (one PR each)
1. Money-correctness tests (and fix anything they find).
2. Go-live checklist (API, page, platform card).
3. Pilot runbook.

## Decisions for the owner
1. Is this order right (tests first)? Recommended: yes.
2. Should the checklist block anything (e.g. disable selling until ready), or only inform? Recommended: only inform.
3. Anything missing from the checklist items above?

## Review follow-up (after #169 was opened)
An outside review found the first checklist looser than this design. It now checks: an active owner; a second active staff member who can work; a hotspot pass on offer when the portal is on, or unused vouchers; M-Pesa test credentials, number and callback address; a test payment that actually arrived; open payment conflicts; text-message sender, sending key and allowance left today; failed messages; saved response targets and active categories; and routers checked in the last 15 minutes that answered. The page says plainly that these are setup checks (stage "setup" or "sandbox") and never reach production.

Still to do, in order: browser and phone check of the page; the cross-ISP Platform readiness view (counts only, no customer data); runbook; a pilot acceptance matrix that consolidates existing tests; backup and restore validation; infrastructure health for platform staff; security and performance review; controlled OxyWiFi sandbox pilot. Anything about production waits for owner authorisation.
