# Router access authorisation: DRAFT, NOT SIGNED

Prepared for the owner's review on 2 Jan 2027. **Claude cannot sign, grant or imply this.** It is the blank form in
`docs/router-write-authorisation-template.md` with the known facts filled in. Every tick box is left empty: ticking is
the owner's decision. Nothing is authorised by this file existing.

## 1. Who is deciding
- Owner name and role: Ezra Nyagaka, platform owner
- ISP / platform: OxyWiFi on Stemic ISP
- Date and place: ______________________

## 2. The independent review
- Reviewer: Ezra Nyagaka, owner. **This is an owner review, not a third-party review.** He is not the author of the code,
  but he commissioned it and signs this form. Record it as what it is.
- Date the review was answered: ______________________
- Where the answered checklist is kept: ______________________ (`docs/router-lab-security-review.md`)
- Open findings marked "must fix first": ______________________
- All "must fix first" findings closed on: ______________________
- Read first: `docs/router-review-brief.md`

## 3. What is allowed (tick only what you accept; anything unticked stays off)
Suggested starting point: Step 1 only.
Step 1 (read only):
- [ ] Read router health and hotspot setup from the named router (no changes).
Step 2 (one change type at a time, each with a fresh preview and your approval):
- [ ] Add missing hotspot pieces (repair). Existing values are never deleted.
- [ ] Change the hotspot IP range (disconnects guests; needs the "guests may be disconnected" tick).
- [ ] Upload the router login page file (login.html) to the hotspot folder.
Never allowed by this form: deleting a router's settings, changing the router's admin login, firewall rules other than
the tagged hotspot NAT rule, anything on a router not named below.

## 4. Where
- Lab or spare router (name, site, management address): ______________________
  (the form is written for a lab router first; a spare should exist before a live one)
- Live router, **Step 1 (read only) at most**: OxyWiFi-Main, site OxyWiFi, management address 100.96.0.2:8729 over the
  WireGuard tunnel, certificate fingerprint `bc70ac44fa0372b6b7e6436a9f0ddd4f45b3802a87dca089cca881ba1f5a0ce9`.
  Customers are on this router. It extends to Step 2 only with a new signed form.
- Backup saved before the first change (`/system backup save`): `before-stemic` saved on 2 Jan 2027 (owner to confirm the file is still listed)
- A spare router is ready to swap in: yes / no

## 5. Limits
- Authorisation starts on: ______________________
- Authorisation ends on (maximum 30 days; renew in writing): ______________________
- Who must be present during a change: ______________________
- Stop rule: if a guest count, error or timeout is unexpected, stop and report. No automatic retry.

## 6. Afterwards
- Rollback tested on the lab router on (date): ______________________
- First real ISP router to extend to (needs a new signed form): ______________________

Switches that must also be turned on by the owner, per the template: `ROUTER_WRITES_ENABLED` on the server, and the
router's own switch (Routers, Writes). Turning them on is the owner's act, not Claude's.

Signature: ______________________   Date: ____________
