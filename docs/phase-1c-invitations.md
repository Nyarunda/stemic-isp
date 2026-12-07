# Phase 1C.2 — invitation API preview (draft)

This increment introduces migration 0009 and scoped, expiring, single-use
invitation records. It is deliberately a draft backend preview, not a production
account onboarding cutover.

## Development-only delivery

`INVITATION_TTL_HOURS` defaults to 24 (range 1–168).
`INVITATION_MANUAL_DELIVERY` defaults to false and must not be enabled
with Secure cookies. For local testing only, set it to true with
`COOKIE_SECURE=false` on an isolated development server. The issuance
response contains the token once; send it to the intended recipient
through the development test harness. Never log it, persist it in a
browser store or put it in audit details. Do not use this method for
production owners: the issuer could act as the recipient if given a
raw token. Real delivery to the recipient is a release gate.

## Preview endpoints

| Method | Path | Purpose |
| --- | --- | --- |
| POST | /api/platform/tenant-invitations | Create an ISP and invite its first owner |
| POST | /api/invitations | Invite staff in the active ISP |
| GET | /api/invitations | List invitation metadata, without token or digest |
| POST | /api/invitations/{id}/revoke | Revoke a pending staff invitation |
| POST | /api/invitations/register | Register a new identity with a token and recipient-chosen password |
| POST | /api/invitations/accept | Accept a token using an existing authenticated account |

Invitation links and tokens are never accepted in URL query parameters. The
client submits them in POST bodies. Existing accounts must authenticate
(including already-enrolled MFA) and their email must match the invitation;
register cannot overwrite an existing account. New users log in normally
after registration and owner/finance roles require MFA before privileged
access. Issuance does not look up global account existence. Issuing an
owner invite creates an ISP with zero memberships until acceptance.

## Transaction and security boundaries

Token generation uses the existing 256-bit CSPRNG and SHA-256 helper;
only the digest is stored. RLS and column privileges protect invitation
metadata; narrow token-digest lookup and row-lock functions operate as
the migration owner, as do the existing credential functions. The runtime
role is not a superuser. The token, not a request tenant ID, identifies the
acceptance scope. Acquiring the existing tenant advisory lock before
locking the invitation serializes acceptance with member changes. The
issuer must still have the authority to grant the role. Acceptance inserts
membership and consumes the token in one transaction, without changing
an existing active or suspended membership. Password hashing is bounded
and happens outside any database transaction. Audit records track
issuance, acceptance and revocation without token material.

## Before merge or release

- Verify formatting, compilation and the full real-PostgreSQL CI suite.
- Reconcile this branch with the final proxy/performance merge; it started
  from the last verified main while PR #5 was still in CI.
- Complete owner invitation recovery, expiry/audit processing, secure
  resend/rotation, delivery to the actual recipient, and Vue management
  and acceptance screens.
- Replace the legacy initial-password owner/staff creation routes, update
  integration fixtures and load harness, and remove direct creation paths.
  They remain unchanged in this draft so the current UI and tests do not
  break; this is not a completed security cutover.
- Test expired and revoked invitations, duplicate acceptance, issuer
  privilege revocation, role escalation, wrong account, tenant isolation,
  digest access, MFA, and privacy. The first integration tests are included.
- Ensure no access to pending tenant billing/network operations before
  owner acceptance. No live payments or router connections.
