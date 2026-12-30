# Operations: backups, recovery and platform health

Status: scripts and procedures written; **never run against production, and not yet rehearsed.**
A backup you have not restored is a hope, not a backup. Rehearse once before go-live.

## What must survive
The database holds everything that matters: customers, money books, payments, vouchers, access
grants, audit trail. The sealed credentials master key (environment) is **not** in the database: store
it separately, offline, or the credentials in a restored database cannot be opened.

## Backups
- `scripts/backup-database.sh` writes a compressed dump, a checksum, proves the dump can be listed,
  and keeps 14 days locally. Run it at least daily from your scheduler (cron or a systemd timer).
- Copy a recent dump **off the server** (another machine or storage). A backup on the same disk is lost
  with the disk.
- The database password comes from `~/.pgpass` or `PGPASSWORD`; the script never contains it.
- Keep dumps private (the script sets mode 0600). They contain customer data.

## Restore check (do this monthly and before go-live)
1. Create an empty database, for example `stemic_restore_check`.
2. `scripts/restore-database.sh <dump> <url of that database>`. It verifies the checksum and refuses
   a database that already has tables.
3. Point a **separate** API instance at it (or run `cargo run --bin isp-migrate` against it to confirm the
   version) and compare: newest schema version, number of tenants, and the closing balance of one ISP
   against its last report.
4. Write down how long it took. That is your real recovery time.

## Disaster recovery
| Situation | What you do | Notes |
|---|---|---|
| API process down | Restart the service. Hotspot sessions already running continue; new RADIUS logins are refused until it is back (no fallback grant, by design). | Customers with time left reconnect after. |
| Database down | Restore the service; if damaged, restore the newest good dump to a new database, run migrations, switch the API's `DATABASE_URL`. | Payments sent by Safaricom during the gap come back through the payment status check; see `mpesa-readiness-audit.md`. |
| Server lost | New server, install, restore the newest off-server dump, restore the master key from its separate store, update DNS, restart FreeRADIUS and the API. | Routers keep their last config; nothing on them needs rebuilding for RADIUS. |
| Bad deploy | Roll the API back to the previous build. Migrations only add; do not run an older build on a database that is two versions ahead without checking the notes of those migrations. | |
| Key lost | Credentials cannot be recovered; routers' stored logins must be re-entered by owners. | Why the key is stored separately. |

Data lost between the last backup and the failure is real loss. Daily dumps mean up to a day.
Enable continuous archiving (WAL) on the database server if you cannot accept that; it is outside this
repository.

## Optional services
`RADIUS_DISCONNECT_WORKER=1` starts the instant-disconnect sender (see `radius-integration.md`). Leave it unset until a router has a saved target and you have tested it.

## Platform health page
**Platform health** (platform staff only) shows what the platform can know about itself: the database
answers (and how fast), the schema is up to date, cookies are secure, the public address is HTTPS,
pretend payments are off, trusted proxies are set, RADIUS is configured, background events are keeping up, text messages are enabled. It
also lists each ISP's readiness: what is still missing, counts and labels only, no customer data.

**Background events** looks at the oldest event that is due but has not been handed on yet. It shows a
warning when one has waited more than 10 minutes, which means the background relay is stuck or behind.
The page shows how many are waiting and the age of the oldest, nothing about what they contain.

It does **not** check disk space, memory, certificate expiry, backups or restores. Use your server's
monitoring for those, and the restore check above for backups. Treat "no warnings" as "settings look
right", never as proof the system is healthy.

## ISP list and support team lists
**ISP Customers** shows each ISP's account number (`ISP-00001`, made automatically and never changed), its
contact mobile number (optional; set it when you create the ISP or with **Edit mobile number**), status,
staff count and date. You can search by name, slug, account number or mobile number. Changing the mobile
number is recorded in the audit log without the number itself.

Each row's menu opens a window: **View details** (account, web address, mobile, status, who created it),
**Edit** (name and mobile), **Pause ISP**, **Reactivate ISP** and **Close ISP**. Pausing or closing signs the
ISP's staff out and stops them signing in; nothing is deleted. Closing asks you to type the ISP's name and
cannot be undone from the app. There is no delete: an ISP's money records must stay.

**Support team** shows each person's mobile number (if one was recorded) and whether their password is a
temporary one or has been set and when it last changed. The system never stores or shows a password in
readable form, and no screen or export shows the stored password code (hash). To help someone who is locked
out, use **Reset password**, which issues a new temporary password once. Lists page 10, 25, 50 or 100 at a
time.

## Slow queries and the database time limit
Every database statement from the API is cancelled after **30 seconds** so one slow query cannot hold a
connection forever. Change it with `DB_STATEMENT_TIMEOUT_MS` in the API's environment (kept between 1000
and 300000). A cancelled statement shows as a failed request, and Postgres logs
`canceling statement due to statement timeout`. If that appears, find the query rather than raising the limit.

Turn on slow-query tracking in Postgres once (this needs a Postgres restart, so do it in a quiet hour):

1. In `postgresql.conf` set `shared_preload_libraries = 'pg_stat_statements'` and
   `log_min_duration_statement = 500` (log anything over half a second).
2. Restart Postgres, then run `CREATE EXTENSION IF NOT EXISTS pg_stat_statements;` as the database owner.
3. Weekly, look at the slowest by total time:
   `SELECT calls, round(total_exec_time) AS total_ms, round(mean_exec_time) AS mean_ms, left(query, 80) FROM pg_stat_statements ORDER BY total_exec_time DESC LIMIT 10;`
4. For one slow query, run it with `EXPLAIN (ANALYZE, BUFFERS)` on a copy or in a quiet hour, and keep the
   plan with the date.

Query texts in these views use placeholders, not values, but treat the output as internal anyway and do
not paste it into chats or tickets.

## Site down and back texts

When a router has an open "unreachable" incident the support line gets one text, and one more when it recovers. The number is the ISP's ticket escalation number (Support > SLA settings) and the ISP's SMS switch must be on. Texts name the router only. Each incident texts once per state, so repeats do not pile up. Pause of new purchases when every router is down is a separate switch on the portal settings page.

## SMS campaigns

Staff with customer-manage permission can send one message (160 characters) to all customers or to hotspot buyers of the last 90 days, from SMS campaigns in the menu, and save templates. Campaign texts are normal notices: ISP SMS switch, opt-out list, daily cap, 8am-8pm sending window and the provider login all apply, a number is texted once per campaign, and a campaign over 2000 numbers is refused. Campaign text is never written to logs or audit details; the audit entry records only the group and the count.

## SMS credits

Platform staff open an ISP under Platform and use SMS credits to add credits (1 to 100000 at a time) and to turn counting on. While counting is on, each text sent uses one credit and the ISP's notices are skipped with the reason "no credits" at zero; the ISP sees the balance on its SMS notices page. Counting is off by default, so nothing changes for an ISP until you turn it on. Buying credits through M-Pesa is not built: it needs a decision on price per text and a platform collection account, and a platform M-Pesa flow is a separate piece of work.

### Who sends the texts

Each ISP either sends through its own provider login (the default) or through yours (they buy texts from you). Set `SMS_PLATFORM_USERNAME` and `SMS_PLATFORM_API_KEY` in the server environment (both or neither; the login is never stored in the database, logged or shown), restart, then choose "Your provider" on the ISP's SMS credits card. Moving an ISP onto your provider turns credit counting on for it unless you say otherwise. The agreed price per text and a note are only a record for you; nothing is charged from them. Buying credits by M-Pesa is still not built.

## Importing customers from a CSV

Customers, then Import from CSV. The first row names the columns: `name` and `phone` required; `email`, `site`, `notes` optional (quote a field that holds commas or line breaks). Up to 500 customers or 400 KB per file. "Check the file" lists every row that needs fixing and adds no one; "Add these customers" works only when every row is good, so a file never half-imports. A number already used by a live customer of the ISP, or repeated in the file, is a bad row, so running the same file twice adds nobody. Only the customer count is written to the audit log. Nothing is sent to any router, and no one is texted. Importing existing voucher codes or payment history is not built.

## ISPs that do not use email

Email is optional everywhere. Three ways to give a person access:

1. **Invitation by email** (unchanged): the person chooses their own password from a link.
2. **A sign-in handed over** (new): a username, optionally a mobile number or email, and a temporary password. The person signs in with the username or the mobile number, must change the password at first sign-in, and sets up two-step sign-in. The temporary password is shown once and expires after 72 hours.
   - Platform support gives a new ISP, or one awaiting or without an owner, its owner this way: `POST /api/platform/tenants/direct` (new ISP) and `POST /api/platform/tenants/{id}/owner-sign-in`.
   - An ISP owner or administrator gives staff a sign-in: `POST /api/users/direct` (role no higher than their own).
3. **Reset by the ISP**: `POST /api/users/{id}/reset-password` issues a new temporary password and ends the person's sessions. It works only for accounts that ISP created with a handed-over sign-in and that belong to no other ISP. Never your own account, never someone ranked above you, never an account that joined by invitation (those people reset their own password). The ISP's own staff do this; Stemic support does not hold their passwords.

Nothing here sends email or SMS. The temporary password is given to the person by whoever created it, so hand it over in person or by a channel you trust. It is never written to logs or audit entries (the audit trail records who did it and the username only).

## Router write switches

Nothing in Stemic writes to a router yet. When write features arrive they must pass two switches, both off by default: the server-wide `ROUTER_WRITES_ENABLED` (exactly `true` turns it on; any other value except unset or `false` refuses to start) and the router's own switch (Routers, Writes; owner with MFA only). A retired router is never allowed. Turning either off stops all writes at once. The audit records only which router and the new state.
