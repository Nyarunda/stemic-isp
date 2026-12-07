# SMS (optional, off by default)

Stemic ISP sends SMS only when the operator turns it on. With
`SMS_ENABLED=false` (the default) nothing is ever sent: the API refuses to
request a code, the profile page hides the verification card, and no sender
program is run. Turning it on needs only configuration, no code change.

## What SMS is used for today

Verifying a user's mobile number. A signed-in user who has saved a mobile
number asks for a code on the profile page and types it back. Verified
numbers show as verified in `GET /api/auth/me` (`phone_verified`). The
platform reports whether SMS is available as `sms_enabled`.

Signing in by mobile number does not require a verified number yet. That is a
possible later tightening and is a separate decision.

## Settings

| Variable | Meaning |
| --- | --- |
| `SMS_ENABLED` | `true` to send, `false` or unset to never send. Any other value stops the API at start. |
| `SMS_SENDER_COMMAND` | Absolute path of the sender program. Required when enabled. |
| `SMS_SENDER_ID` | Optional alphanumeric sender name, at most 11 characters. |
| `SMS_TIMEOUT_SECONDS` | 1 to 60, default 15. The sender is killed after this. |
| `SMS_DAILY_LIMIT` | Messages per UTC day across the platform, 1 to 1,000,000, default 500. A cost cap. |

Invalid settings stop the API at start with the name of the setting.

## The sender program

The API runs `SMS_SENDER_COMMAND --to +2547XXXXXXXX [--sender NAME]` with the
message text on standard input and an empty environment (only `PATH`). Exit
status 0 means the provider accepted the message; anything else is a failure.
The recipient and text are checked first (international number, printable
ASCII, at most 160 characters), so arguments never carry free text. This is
the same trust model as the sendmail relay for invitations: no HTTP client
inside the API, and provider credentials stay outside it.

`infrastructure/sms/africastalking-send.sh` is a sender for Africa's Talking.
It reads `/etc/stemic/sms.conf` (mode 0600, owned by the API's service user):

    AT_USERNAME=your-username
    AT_API_KEY=your-api-key

and passes the key to `curl` through a private temporary file, never on the
command line. Another provider needs only another small script with the same
contract. Run the script by hand with a real number before enabling SMS.

## Verification code rules

Six random digits from the operating system, valid 10 minutes, stored only as
a SHA-256 hash bound to the user and number, never logged or audited. One
request a minute and five an hour per user, five wrong attempts per code, a
new code cancels older ones. Changing or removing the number removes the
verification and cancels outstanding codes. The limits are enforced in the
database (migration 0014); the application role cannot read the code table.
Every request and attempt is audited without the code.

## Failure behaviour

If the sender fails or times out, the user sees "could not be sent", the code
stays valid until it expires, and the failure is logged with the number masked
(`+2547****5678`). If the daily limit is reached the user is told to try
tomorrow. Nothing here affects sign-in.

## Not included yet

Invoice and payment notices to customers, and inviting ISP staff by SMS or
WhatsApp, need a provider decision and per-ISP sender settings. They would
reuse this sender contract.
