# Router access authorisation (template, unsigned)

Status: **blank form for the owner.** Claude cannot sign, grant or imply this. Nothing in the platform connects to a
real router until (1) the independent reviewer has answered `docs/router-lab-security-review.md` and (2) the owner
fills in and signs this form, and (3) the matching switch is turned on by the owner, per router, in the app
(`ROUTER_WRITES_ENABLED` plus the router's own switch). Until then everything stays mock-only and the router login page
and RADIUS settings are pasted by hand.

## 1. Who is deciding
- Owner name and role:
- ISP / platform:
- Date and place:

## 2. The independent review
- Reviewer (name, firm or role; must not be the author of the code):
- Date the review was answered:
- Where the answered checklist is kept:
- Open findings the reviewer marked "must fix first" (list, or "none"):
- All "must fix first" findings closed on (date):

## 3. What is allowed (tick only what you accept; anything unticked stays off)
Step 1 (read only):
- [ ] Read router health and hotspot setup from the named lab router (no changes).
Step 2 (one change type at a time, each with a fresh preview and your approval):
- [ ] Add missing hotspot pieces (repair). Existing values are never deleted.
- [ ] Change the hotspot IP range (disconnects guests; needs the "guests may be disconnected" tick).
- [ ] Upload the router login page file (login.html) to the hotspot folder.
Never allowed by this form: deleting a router's settings, changing the router's admin login, firewall rules other than
the tagged hotspot NAT rule, anything on a router not named below.

## 4. Where
- Named lab router (name, site, management address):
- Backup saved before the first change (`/system backup save`): date and file name:
- A spare router is ready to swap in: yes / no

## 5. Limits
- Authorisation starts on:
- Authorisation ends on (maximum 30 days; renew in writing):
- Who must be present during a change:
- Stop rule: if a guest count, error or timeout is unexpected, stop and report. No automatic retry.

## 6. Afterwards
- Rollback tested on the lab router on (date):
- First real ISP router to extend to (needs a new signed form):

Signature: ______________________   Date: ____________
