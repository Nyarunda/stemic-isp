# Phase 1C.2 — invitation-only onboarding

Migration 0009 replaces administrator-created ISP owner and staff passwords
with time-limited, recipient-specific invitations. Existing users retain their
credentials and memberships. Old POST /api/platform/tenants and POST /api/users
are removed; GET listings and membership updates are unchanged.

## Deploy

1. Back up the development database and apply migration 0009 using isp-migrate.
2. For production set APP_ORIGIN=https://your-isp-domain, COOKIE_SECURE=true,
   INVITATION_MAIL_FROM to a verified sender, and INVITATION_SENDMAIL_PATH to an
   absolute path to a trusted sendmail-compatible local MTA (default
   /usr/sbin/sendmail). Configure that MTA to queue to your authenticated TLS
   email relay; verify SPF/DKIM/DMARC, delivery and bounce handling separately.
3. Never enable INVITATION_MANUAL_DELIVERY in production. With no delivery
   configured issuance fails before creating an organisation or invitation.
   For local loopback-only tests set INVITATION_MANUAL_DELIVERY=true,
   COOKIE_SECURE=false, API_BIND=127.0.0.1:8080 and
   APP_ORIGIN=http://127.0.0.1:5173. Manual delivery is refused with a public
   bind, non-local origin, secure cookie or configured mail sender.
4. INVITATION_TTL_HOURS defaults to 24 (range 1–168). Expiry is enforced by
   PostgreSQL at acceptance, independent of background cleanup.

The relay receives a short plaintext MIME message through stdin only, no
shell and no inherited application secrets. Only the validated intended
recipient is in the To header. A successful exit means the relay accepted the
message, not inbox delivery. The operator is responsible for relay access
controls, TLS, spool permissions and retention. Two concurrent submissions
maximum per process (a burst waits up to five seconds for a slot before the
invitation is marked failed), ten-second child-exit deadline, no database connection
held while mailing. Failure or interrupted submission leaves an auditable
pending/failed invitation. Resend invalidates the old token and creates a
new token; queued-but-late old emails cannot be used. No raw token in
database, API production response, audit or URL query.

## API and workflow

| Method | Path | Purpose |
| --- | --- | --- |
| POST | /api/platform/tenant-invitations | Create an ISP and invite its first owner |
| GET | /api/platform/tenant-invitations | Platform owner invitation history |
| POST | /api/platform/tenant-invitations/{id}/resend | Rotate first-owner token |
| POST | /api/platform/tenant-invitations/{id}/revoke | Revoke first-owner invite |
| POST | /api/platform/tenants/{id}/owner-invitation | Invite a new owner for an ISP with no active owner |
| POST | /api/invitations | Issue a staff invitation |
| GET | /api/invitations | Scoped staff invitation history |
| POST | /api/invitations/{id}/resend | Rotate staff token |
| POST | /api/invitations/{id}/revoke | Revoke staff invite |
| POST | /api/invitations/preview | Review ISP, email, role and expiry |
| POST | /api/invitations/register | Create identity and membership using token and recipient password |
| POST | /api/invitations/accept | Explicit consent by authenticated matching account |

The link uses /invite#TOKEN. The Vue screen strips the fragment from the
address bar, retains it only in memory, previews the details and requests
explicit consent. Existing recipients sign in and complete MFA before
acceptance. New users choose their own password and log in normally.
Owner/finance roles still require MFA before privileged access. The
platform and staff screens display pending/accepted/revoked/expired status
and delivery state, never a reusable production token. Reload during
MFA requires reopening the original link.

A newly invited ISP has database status pending_owner and is displayed as
Awaiting owner. First-owner acceptance atomically activates the tenant;
there is no usable tenant membership before acceptance. Future commercial provisioning and
router activation must also gate on an accepted active owner with MFA.
Recovery may only issue a new owner invite if the ISP is active or pending_owner, has no
active owner (every owner membership or account is suspended, disabled or gone) and no
unrevoked unaccepted owner invite. An ISP whose other staff are still active stays active
during recovery; one with no active members returns to pending_owner. Both the ISP creation
(`platform.tenant_create`) and the recovery (`platform.owner_recovery`) are audited. This is
not account password recovery or a shortcut for transferring ownership.

## Integrity

256-bit random tokens, SHA-256 digest indexed and inaccessible for bulk
runtime reads. A tenant advisory lock is shared with membership administration;
a locked invitation row is checked again after hashing. A narrow database
function independently checks token, issuer status/rank, email/session,
tenant and expiry, then creates the identity (new users only), membership
and acceptance marker together. Direct runtime INSERT into users and
memberships is revoked. Existing active or suspended memberships are never
changed by accepting an invitation. The API records issuance, denial,
delivery status, revocation, rotation and acceptance without secrets.
Expiry auditing processes at most 100 rows every five minutes with
SKIP LOCKED, once per record; expiry itself is immediate.

The scoped runtime DB role is trusted application infrastructure, not a
cryptographic user principal. Database superusers can alter data.
Email possession is the new-account proof; a compromised mailbox or link
can permit takeover before MFA enrollment, so secure mail transport,
short TTL, recipient identity verification and revocation remain important.

## Verification

Real PostgreSQL integration tests cover no identity before consent,
atomic token consumption, concurrent acceptance and resend, role and
tenant boundaries, revoked issuer, expired token, recovery, old endpoint
removal, direct INSERT denial, mandatory MFA and local relay submission
with no production response token. The existing soak harness now creates
its isolated test ISPs through invitation registration.

CI is required for the full cutover. Mock relay tests cannot prove a
real production mail relay is configured or that email arrives. Production
deployment requires an operator-controlled relay and an end-to-end test
using a real mailbox, plus browser UX verification and extended soak.
