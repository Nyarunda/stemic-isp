# Abuse review: CSV import and SMS campaigns

Status: review only. A test idea for each risk. Nothing was changed.
Facts from `docs/operations.md` unless marked "check in the code".

## CSV import

Known limits: 500 rows or 400 KB. Check adds nobody. Add runs only when every row is good. Duplicate live phone, or a repeat in the file, is a bad row. Audit stores the count only. No text is sent. No router is touched.

| # | Risk | Why it matters | Test that catches it |
|---|------|----------------|----------------------|
| C1 | Spreadsheet formula injection | A cell starting with `=`, `+`, `-` or `@` can run as a formula when staff open an export. | Import a row whose name is `=cmd|'/c calc'!A0` (or `=1+1`). Open any later export of customers. The cell must be text, not a formula. Check in the code whether names are prefixed or rejected. |
| C2 | Oversized file | A huge upload can tie up the API. | Upload a file over 400 KB, and a file with 501 data rows. Both must be refused. No customer added. |
| C3 | Duplicate phones | Two live customers with one number break receipts and opt-out. | File with the same phone twice. File whose phone already belongs to a live customer. Both rows bad. Second run of a good file adds nobody. |
| C4 | Half import | A crash mid-file leaves a partial list. | A file with one bad row at the end. Check passes nothing to Add, or Add is disabled. Count of customers unchanged. |
| C5 | Extra columns or missing header | A wrong file should not be guessed. | File with no header, and a file with only `email`. Refused. Check in the code the exact error. |
| C6 | Control characters in name or notes | Can break the UI or a later text. | A name with a newline or a tab. Refused or stripped. Check in the code. |

## SMS campaigns

Known rules: 160 characters. Customer-manage permission. Opt-out list, daily cap, 8am-8pm, provider login. One text per number per campaign. Over 2000 refused. Audit stores group and count only. Credits apply when counting is on.

| # | Risk | Why it matters | Test that catches it |
|---|------|----------------|----------------------|
| S1 | Spam to everyone | One click can text the whole ISP. | Campaign to "all customers" on a test ISP with 3 numbers. Confirm the confirm step exists. Check in the code whether a second confirm is required. |
| S2 | Opted-out people still get it | Opt-out must win. | Opt out one number. Campaign to all. That number is not in the send list. Audit count excludes it. |
| S3 | Burning credits | A large campaign can empty the balance and then skip real notices. | Counting on, balance 2, campaign of 5. Two sent, three skipped "no credits", balance 0. Later receipt notices also skip. |
| S4 | Repeat send | A double click doubles the cost. | Submit the same campaign twice. Second is a no-op or a new campaign that still texts each number once. Check in the code which. |
| S5 | Over 2000 | A bug could text a whole region. | A group of 2001. Refused. No notices queued. |
| S6 | Text in the audit or logs | Campaign body must not be stored in audit details. | After a campaign, read the audit row. Group and count only. No body. |
| S7 | Night send | 8am-8pm window. | Campaign at 21:00 (or with the clock set). Not delivered until the window. Check in the code whether it is held or dropped. |
| S8 | Wrong tenant | Staff of ISP A must not text ISP B. | Sign in as A, campaign. Only A's numbers. Check in the code that the group query is tenant-scoped. |

## Check in the code

- Whether CSV names starting with `=` are rejected, escaped, or stored raw.
- The exact confirm UI for a campaign.
- Whether a repeated campaign submit is idempotent.
- Held vs dropped outside 8am-8pm.
