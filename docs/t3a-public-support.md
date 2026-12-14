# T3a: public customer support (backend)

Customers open and follow support tickets without an account. They prove
control of a Kenyan mobile number with an SMS code. Migration `0041`.

Off by default. An ISP opts in (`public_enabled`) and sets its own daily text
allowance (0 to 100). The platform sets one shared allowance
(`PUBLIC_SUPPORT_SMS_DAILY_LIMIT`, default `0`; the approved value when
enabled is `1000`). Nothing is sent while either is `0` or `SMS_ENABLED` is off.

## API (all under `/api`)

Public, per ISP slug (unknown, inactive and not-opted-in look the same: 404):

| Route | Purpose |
|---|---|
| `GET /public/support/{slug}` | name, care details, categories, whether verification is available |
| `POST .../verify` `{phone}` | send a code; same answer for customers and strangers |
| `POST .../verify/confirm` `{challenge_id, code}` | returns a 15 minute `grant` |
| `POST .../tickets` `{grant, category_id, subject, message, idempotency_key}` | open a ticket; returns the number and a private `access_token`, once |
| `POST .../tickets/mine` `{grant}` | tickets of the verified number |
| `POST .../tickets/view` `{number, access_token}` | ticket and public messages only |
| `POST .../tickets/reply` `{number, access_token, message, idempotency_key}` | customer reply |
| `POST .../tickets/recover` `{grant, number}` | new token; the old one stops working |

Tokens travel in request bodies, never in URLs, so they stay out of access logs.

Staff:

| Route | Permission |
|---|---|
| `GET/PUT /tickets/portal-settings` | `tickets.settings` |
| `GET /tickets/{id}/callback` | `tickets.manage`; audited without the number |

## Approved limits

OTP valid 10 minutes, 5 attempts, single use, newest code only. Requests per
number: 1 a minute and 5 an hour. Requests per reliable client address: 10 an
hour. Grant 15 minutes. At most 5 open tickets per number (resolved and closed
do not count). At most 500 messages per ticket. Recovery for 30 days after
closing. Customers cannot reopen a closed ticket; a reply to a resolved ticket
reopens it; a reply to `pending_customer` moves it to `in_progress`.

A client address is "reliable" only when it is a public address (after the
trusted-proxy rules). Loopback or private addresses usually mean an
unconfigured reverse proxy, where every visitor would share one key, so the
per-address limit is skipped for them; the per-number limits and both budgets
still apply. Set `TRUSTED_PROXIES` in production.

## Security model

* **Database confinement.** Every public statement runs with
  `app.ticket_portal = on` and the ISP, never with a user. Row-level policies
  require both. Staff sessions never carry the setting, so even an owner cannot
  read codes, grants, token hashes, rate records or budgets. The portal reads
  portal tickets and public messages only, cannot read other ISPs, and can only
  write what the customer flow writes. `guard_ticket_status` has an explicit
  portal branch: only `resolved -> open` and `pending_customer -> in_progress`,
  no other column, and closed tickets are refused.
* **Hashes.** Codes are HMAC-SHA-256 under a purpose subkey of the ISP data
  key, so a leaked table cannot be brute-forced offline. Grants and access
  tokens are 256-bit random values stored as SHA-256 hashes.
* **The number** is stored sealed (AES-256-GCM) under the ISP data key, so
  master-key rotation re-wraps the data key and everything stays readable. It
  is found again through a keyed hash. Staff with `tickets.manage` can read it
  through the audited callback route only.
* **Separate SMS path.** `Sms::send_public` has its own concurrency slots and
  never touches the shared daily counter. Allowance is reserved in the database
  (ISP and platform rows) and committed before sending; it is given back only
  when nothing left the server. An uncertain outcome stays spent.
* **No secrets in logs.** Numbers, codes, grants and tokens are never logged,
  audited, or shown in toasts.
* **Retention** (hourly job): codes and grants 24 hours, rate records 48
  hours, request keys 7 days, spend records 90 days, revoked access tokens 48
  hours. Delete policies require the portal and worker settings together and
  only match rows already past retention.
* **API CSP.** API responses send
  `default-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'`.

## Needed before the customer page (T3b) is served

The web app itself is served by something other than the API, so its policy
must be set there. Required: `default-src 'self'; script-src 'self';
style-src 'self'; img-src 'self' data:; connect-src 'self'; frame-ancestors
'none'; base-uri 'none'; form-action 'self'`, with no inline scripts. Check the
production build against it before enabling the portal for an ISP.

## Known limits

* The keyed number index uses the ISP's active data key. Data-key versioning
  is not rotated anywhere today; if that is ever added, the index must be
  rebuilt (the sealed numbers record their key version and keep working).
* Erasing a customer does not erase the requester number on portal tickets.
  Decide the retention rule before the first pilot.
* A replayed ticket-creation request returns the ticket number but not the
  token (it is shown once); the customer recovers access with a fresh code.
