# Staff cheat-sheets

Status: one page per role. Plain English. Exact button names that are not confirmed say "check in the code".
Roles in the product: owner, admin, finance, support, technician, viewer. Admin is not given its own page here; treat admin as owner for daily work unless the owner says otherwise. Check in the code for what admin cannot do.

## Owner

Daily
- Sign in with two-step. Glance at open tickets and any site-down notice.
- If sales are paused, check whether every router is unreachable. That is the default pause.

Weekly
- Invite or remove staff. You are the last owner; the system will not let you remove yourself if you are the only one.
- Read the go-live checklist. Leave production payments off until you have authorised them in writing.
- Confirm SMS credits if counting is on.

Do not touch
- Production M-Pesa settings, callback tokens, or the IP allow-list.
- Router write features (hotspot setup, WireGuard, firewall). They are not authorised.
- Another ISP's data. You only see yours.
- The database, the server, or `.env`.

## Finance

Daily
- Match payments that did not credit. A receipt is a claim until the status check agrees.
- Do not "fix" a mismatch by typing a payment. Ask the owner.

Weekly
- Wallet adjustments, if you do them, stay inside the limit. Check in the code for the exact cap.
- Voucher voids and expiry hit the books. Do not void a batch to clean up old stock from another system.
- Export or read the reports you need. Do not change tax mode after you have issued invoices without the owner.

Do not touch
- Journal lines. They are not editable. A wrong entry is reversed, not edited.
- Production paybill or shortcode.
- Customer erase. That is a separate decision.

## Support

Daily
- New tickets. Reply so the first-response clock stops. Waiting on the customer pauses the clock; say so in the ticket.
- Site-down texts go to the escalation number, not to every customer.

Weekly
- Tickets past target. Level 1 is a timeline mark. Level 2 is one text to the escalation number. You do not get assigned by the raise.
- Opt-outs. A customer who opted out must not get campaigns.

Do not touch
- Prices, tax, wallet, or voucher batches.
- RADIUS settings or the router.
- Closing a ticket you have not resolved, if your role cannot. Check in the code.

## Technician

Daily
- Routers: reachable or not. An open "unreachable" incident on every router pauses new sales.
- RADIUS preview is read-only. You paste it on the router yourself, after a backup.

Weekly
- One test login on a pass you control.
- Disconnect queue stays off unless the owner has tested a saved target and turned the worker on.

Do not touch
- Money, invoices, or SMS campaigns.
- Production callbacks.
- Any screen that writes config to the router. That is blocked pending a lab review and written authorisation.

## Check in the code

- Permission keys behind each role (`tickets.manage`, `tickets.assign`, finance adjust, and so on).
- Whether admin can change billing settings.
- The exact name of the go-live checklist in the UI.
