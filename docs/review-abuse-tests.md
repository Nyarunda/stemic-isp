# Abuse and failure test ideas

Status: ideas only. Not tests. Turn the useful ones into real tests yourself.
No code was changed.

## Hostile customer (portal / RADIUS)

| # | Try | Expected | Suggested test |
|---|-----|----------|----------------|
| C1 | Redeem the same voucher twice, including in parallel | Second fails; one pass; one journal effect | Two concurrent redeems, one wins |
| C2 | Redeem a voided, expired, or unknown code | Same generic refusal; no code oracle | Wrong, voided, expired all look alike |
| C3 | Burst wrong codes from one phone and one IP | Stop at 5 / phone / 10 min and 20 / IP (`FAILS_PER_PHONE`, `FAILS_PER_IP` in `vouchers.rs`) | 6th phone attempt refused |
| C4 | Replay a portal order pay with the same idempotency key and a different amount | 409; no second credit | Fingerprint mismatch |
| C5 | Hit mock-pay when `PORTAL_MOCK_PAYMENTS` is false | Refused | Flag off |
| C6 | Connect with a voucher after the 24 h unused window | Rejected by authorize | TooLateToStart |
| C7 | Two devices, one code, devices per pass 1 (the default) | Second refused | Authorize on second MAC |
| C8 | Devices per pass 2: a third device; and a second device after the pass time is used up | Third refused; second refused (time used up); a known device still resumes; end time never moves | `a_pass_can_be_used_on_as_many_devices...` covers the first half; add the expired case |

## Hostile agent

| # | Try | Expected | Suggested test |
|---|-----|----------|----------------|
| A1 | Issue a batch larger than the float | Conflict; no codes; no journal | Float 100, batch 101 |
| A2 | Retry batch create with the same idempotency key | Conflict; codes not shown again | Second call 409 |
| A3 | Top up with a reused key and a different amount or agent | Conflict | Key bound to agent + amount |
| A4 | Request a void of codes from another batch | Refused | Hash lookup scoped to batch |
| A5 | Approve own void when a second staff member exists | Forbidden | Membership count > 1 |
| A6 | Suspended agent issues a batch | Conflict | Status check under lock |

## Hostile ISP staff

| # | Try | Expected | Suggested test |
|---|-----|----------|----------------|
| S1 | Post a journal entry with a reused key and different lines | 409 | Fingerprint mismatch |
| S2 | Reverse a reversal | 400 | `reverse` rejects |
| S3 | Use a key starting with `reversal:` for a normal post | 400 | Reserved namespace |
| S4 | Rotate the M-Pesa callback token as a non-owner | Forbidden | Role check |
| S5 | Set production allow-list to `0.0.0.0/0` or empty-then-expect-accept | Refused / production stays closed | `acceptable_entry`, empty list |
| S6 | Read another tenant's customers by sending a tenant id | Denied; session tenant wins | RLS + session |
| S7 | Approve a void without MFA | MFA required | `require_mfa` |

## Failure and race

| # | Try | Expected | Suggested test |
|---|-----|----------|----------------|
| F1 | Callback body over the size cap | 404 (same as bad token) | `admit` body_len |
| F2 | Callback with wrong token | 404, rate-limited | Constant-time, no oracle |
| F3 | Duplicate confirmation | Ack, one receipt row | `Ingested::Duplicate` |
| F4 | Confirmation then crash before status query | Claim stored, no credit | Ingest without match |
| F5 | Redeem and void the same voucher at once | One wins; books once | Lock order |
| F6 | RADIUS authorize while API is down | NAS gets no Accept (fail closed) | Not an automated test; note for the pilot |
| F7 | Journal lines that do not balance | 400 before insert; DB would also reject | `validate` |

## Out of scope for these tests

- Live Safaricom, live RADIUS, router writes.
- Importing old voucher codes (option 3: do not build).
