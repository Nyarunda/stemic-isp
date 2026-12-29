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
pretend payments are off, trusted proxies are set, RADIUS is configured, text messages are enabled. It
also lists each ISP's readiness: what is still missing, counts and labels only, no customer data.

It does **not** check disk space, memory, certificate expiry, backups or restores. Use your server's
monitoring for those, and the restore check above for backups. Treat "no warnings" as "settings look
right", never as proof the system is healthy.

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
