# Phase 1C.4 — sign-in identifiers and the platform support team

## Signing in

One field accepts an email address, a mobile number or a username.

| Input | Treated as |
|---|---|
| Contains `@` | Email (lower-cased) |
| Starts with a letter | Username: 3–32 of `a-z 0-9 . _ -`, lower-cased |
| Anything else | Mobile number, stored as E.164 |

Kenyan local forms are normalised: `0712 345 678`, `712345678`,
`254712345678` and `+254 712-345-678` all become `+254712345678`.
International numbers need their `+` and country code.

- **ISP staff** join by email invitation, then add a mobile number under
  *Profile and sign-in* and can sign in with it from then on. Each number
  belongs to one account. A number can be removed as long as the account
  keeps another identifier.
- **Platform support staff** sign in with the username the platform
  administrator gives them.
- The API accepts `{"login": ..., "password": ...}`. The old `email` field
  name still works.
- Mobile numbers are not verified by SMS yet. Verification, and SMS
  one-time codes, can be added once an SMS provider is connected.

## Platform support team

Each staff member holds only the permissions granted to them:

| Permission | Allows |
|---|---|
| `platform.tenants.read` | ISP list, status, member counts |
| `platform.tenants.manage` | Create ISPs, owner invitations, owner recovery |
| `platform.members.read` | An ISP's staff accounts and roles |
| `platform.members.manage` | Deactivate or change the role of an ISP staff member from the Support view. Owners are never reachable; each change is in the ISP's activity log under the support person's name. Granted to existing holders of `platform.tenants.manage` by migration 0058. |
| `platform.audit.read` | ISP and platform activity logs |
| `platform.transactions.read` | An ISP's accounts and journal transactions |
| `platform.staff.manage` | Add staff, set permissions, reset passwords, suspend |

The first administrator (`isp-migrate create-platform-admin`), and any staff
who existed before this change, hold every permission.

### Rules (enforced in the database as well as the API)

- A manager can grant, remove or act on only permissions they hold
  themselves.
- Nobody changes their own access.
- At least one active staff manager always remains. Staff changes are
  serialised, so two managers cannot remove each other at the same moment.
- Reading transactions or activity logs across ISPs is also blocked by
  database policies tied to the grants table, not only by the API.

### Onboarding with a temporary password

1. The manager adds a staff member: a username, a name and permissions. They
   can type a temporary password or let the system generate one (16
   characters, no look-alike characters). It is valid for 72 hours, and a
   generated one is shown once.
2. The manager hands over the username and temporary password privately.
3. At first sign-in, the staff member must choose their own password. Until
   then every other endpoint answers `password_change_required`.
4. Next, they must set up two-step sign-in (all platform staff need it).
5. **New temporary password** (when a password is forgotten) issues a fresh
   one, clears two-step sign-in so it is enrolled again, and ends all of the
   person's sessions. **Suspend** ends their sessions immediately.

The administrator does see the temporary password, by your choice. It
stops working after first use (it must be changed) or after 72 hours.

### Support views

`/platform/tenants/{id}/members`, `/audit`, `/accounts`, and
`/journal/entries` are read-only. Each access is written to that ISP's own
activity log as `platform.support_view`, with the resource viewed and the
staff username. ISPs can see who from support looked, and when.
`/platform/audit` lists platform-level activity.

## API

| Method | Path | Permission |
|---|---|---|
| POST | `/api/auth/password` | Signed in (works with a temporary password) |
| PATCH | `/api/auth/profile` | Signed in |
| GET | `/api/platform/permissions` | `staff.manage` |
| GET, POST | `/api/platform/staff` | `staff.manage` |
| PATCH | `/api/platform/staff/{id}` | `staff.manage` |
| POST | `/api/platform/staff/{id}/reset-password` | `staff.manage` |
| GET | `/api/platform/tenants/{id}/members` | `members.read` |
| GET | `/api/platform/tenants/{id}/audit` | `audit.read` |
| GET | `/api/platform/tenants/{id}/accounts`, `/journal/entries` | `transactions.read` |
| GET | `/api/platform/audit` | `audit.read` |

## Not yet included

- Making changes inside an ISP on its behalf. This needs time-limited,
  consented access, and is a separate decision.
- Verifying mobile numbers by SMS, and SMS sign-in codes (needs a provider).
- Inviting ISP staff by mobile number instead of email. Invitations are
  delivered by email today.
- Subscriber (end-customer) accounts. These belong to the Phase 9
  self-service portal.


## Credential concurrency hardening (migration 0011)

Password verification and hashing remain outside the database transaction.
After verification, login locks the user row and rechecks the exact
observed password hash, identifier, current status, lockout and temporary
password expiry. The lock is held through session creation, so a reset
that wins first invalidates the old credential, and a reset that runs
after login revokes the session that login just created. A stale result
does not change the new credential's failure counters.

Password changes compare the exact observed hash under the same lock,
recheck the live session, lockout and expiry, then revoke other sessions.
Two concurrent first-password changes cannot both succeed. Temporary
sessions cease to authenticate when their password expires even if the
cookie was issued earlier.

Migration 0011 is additive relative to the deployed migration history,
but replaces the old three-argument password-change database function;
apply it with the matching API build (do not mix old and new API versions).
The tests exercise the stale-snapshot boundary, concurrent password
replacement and a session which crosses the expiry deadline. Mobile
numbers remain unverified until SMS proof of possession is implemented.
No new dependencies or services.
