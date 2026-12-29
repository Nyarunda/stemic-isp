# Abuse review: CSV import and SMS campaigns

Status: review only. A test idea for each risk. Nothing was changed.
Facts from `docs/operations.md` unless marked "check in the code".

## CSV import

Known limits: 500 rows or 400 KB. Check adds nobody. Add runs only when every row is good. Duplicate live phone, or a repeat in the file, is a bad row. Audit stores the count only. No text is sent. No router is touched.

| # | Risk | Why it matters | Test that catches it |
|---|------|----------------|----------------------|
| C1 | Spreadsheet formula injection | A cell starting with `=`, `+`, `-` or `@` can run as a formula when staff open an export. | Import a row whose name is `=cmd|'/c calc'!A0` (or `=1+1`). Open any later export of customers. The cell must be text, not a formula. From the code: the import stores names as typed, so a `=` name is stored raw. The existing exports escape any cell starting with `=`, `+`, `-`, `@`, tab or return and carry no customer names. Add a test that a customer named `=1+1` never appears unescaped in any export. |
| C2 | Oversized file | A huge upload can tie up the API. | Upload a file over 400 KB, and a file with 501 data rows. Both must be refused. No customer added. |
| C3 | Duplicate phones | Two live customers with one number break receipts and opt-out. | File with the same phone twice. File whose phone already belongs to a live customer. Both rows bad. Second run of a good file adds nobody. |
| C4 | Half import | A crash mid-file leaves a partial list. | A file with one bad row at the end. Check passes nothing to Add, or Add is disabled. Count of customers unchanged. |
| C5 | Extra columns or missing header | A wrong file should not be guessed. | File with no header, and a file with only `email`. Refused. Check in the code the exact error. |
| C6 | Control characters in name or notes | Can break the UI or a later text. | A name with a newline or a tab. Refused: names and sites reject control characters; notes allow a newline only. |

## SMS campaigns

Known rules: 160 characters. Customer-manage permission. Opt-out list, daily cap, 8am-8pm, provider login. One text per number per campaign. Over 2000 refused. Audit stores group and count only. Credits apply when counting is on.

| # | Risk | Why it matters | Test that catches it |
|---|------|----------------|----------------------|
| S1 | Spam to everyone | One click can text the whole ISP. | Campaign to "all customers" on a test ISP with 3 numbers. Today there is one dialog and one Send button, no second confirmation. |
| S2 | Opted-out people still get it | Opt-out must win. | Opt out one number. Campaign to all. That number is not in the send list. Audit count excludes it. |
| S3 | Burning credits | A large campaign can empty the balance and then skip real notices. | Counting on, balance 2, campaign of 5. Two sent, three skipped "no credits", balance 0. Later receipt notices also skip. |
| S4 | Repeat send | A double click doubles the cost. | Submit the same campaign twice. Not idempotent: a second submit makes a second campaign, and each campaign texts each number once. The button is disabled while sending; test a fast double click and expect one campaign. |
| S5 | Over 2000 | A bug could text a whole region. | A group of 2001. Refused. No notices queued. |
| S6 | Text in the audit or logs | Campaign body must not be stored in audit details. | After a campaign, read the audit row. Group and count only. No body. |
| S7 | Night send | 8am-8pm window. | Campaign at 21:00 (or with the clock set). Held and retried inside the window, not dropped. |
| S8 | Wrong tenant | Staff of ISP A must not text ISP B. | Sign in as A, campaign. Only A's numbers. Check in the code that the group query is tenant-scoped. |

## Check in the code

- Answered above from the code: raw names, held at night, no idempotency on resubmit.
- Still open: whether a second confirm step is wanted for "all customers". Today the dialog has one Send button and no second confirmation.
