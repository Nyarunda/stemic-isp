# Safaricom production readiness pack

Status: a list of materials to collect. Not a go-live approval.
Start gathering these while sandbox work continues. Do not put secrets in git.
See also `docs/mpesa-readiness-audit.md` (older audit; confirm current code before relying on its "missing" rows).

## What Safaricom / Daraja typically ask for

| # | Material | Who holds it | Notes |
|---|----------|--------------|-------|
| 1 | Registered business name and certificate | Owner | Must match the Paybill or Till owner |
| 2 | KRA PIN | Owner | |
| 3 | Directors' IDs | Owner | As the Paybill application requires |
| 4 | Paybill or Till number | Owner / Safaricom | Decision: each ISP owns its own |
| 5 | Daraja app (production), consumer key and secret | Owner, then sealed in Stemic | Never in git, never in the browser |
| 6 | Passkey / initiator name for the shortcode | Owner, sealed | |
| 7 | Callback URLs (confirmation, validation, STK result) | Platform | Unguessable per-environment token in the path |
| 8 | Production source IP allow-list | Owner sets in Stemic; Safaricom publishes ranges | Empty list must refuse production callbacks |
| 9 | Public HTTPS endpoint with a valid certificate | Platform | No self-signed in production |
| 10 | Test MSISDNs and expected amounts for the go-live test | Owner + Safaricom | |
| 11 | Statement or reconciliation sample | Owner | For the unmatched-receipt process |
| 12 | Support contact at Safaricom | Owner | Named person for shortcode issues |

## What Stemic must show before production is switched on

- Sandbox STK and C2B (or the paths you actually use) completed with recorded receipts.
- One receipt credits once. A replay does not double-credit.
- Amount or shortcode mismatch does not credit.
- Late success after an expired order does not reopen the order; money is held or credited forward, never lost.
- `PORTAL_MOCK_PAYMENTS` is not true when cookies are secure / production is on.
- Production callbacks rejected when the IP is outside the allow-list.
- Audit rows for accepted and rejected callbacks, with no token, no full phone, no raw body.
- A written owner approval naming the shortcode and the go-live date.

## Collection checklist

- [ ] Business certificate and KRA PIN copies stored outside git
- [ ] Paybill or Till allocated
- [ ] Daraja production app approved
- [ ] Consumer key, secret, and passkey sealed (not emailed in clear text)
- [ ] Callback URLs registered with Safaricom
- [ ] Production IP allow-list entered and tested with a non-matching IP
- [ ] Sandbox end-to-end pass attached to the pilot notes
- [ ] Owner written approval filed

## Not in this pack

- SMS credits purchased via M-Pesa (needs a price and a collection shortcode first).
- Any router write.
