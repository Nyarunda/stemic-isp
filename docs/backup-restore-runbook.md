# Backup and restore runbook

Status: steps for the pilot server. Builds on `docs/operations.md`.
Platform health does not check backups, restores, or disk space. A green health page is not proof of a backup.

Never run a restore against the live database. The restore script refuses a database that already has tables.

## What must survive

The database: customers, books, payments, vouchers, passes, audit.
The master keys (`ISP_MASTER_KEYS` and `ISP_ACTIVE_MASTER_KEY` in the server's environment) are not in the database. Store them separately, offline. Without them a restored database cannot open stored secrets.

## Daily backup

| Step | Who | What |
|------|-----|------|
| 1 | Whoever runs the server | Run `scripts/backup-database.sh` at least daily (cron or a systemd timer). |
| 2 | Same | Confirm a new dump and a checksum appeared. Mode should be 0600. |
| 3 | Same | Local keep is 14 days. Older local dumps may be removed by the script. |

Password comes from `~/.pgpass` or `PGPASSWORD`. It is not in the script.

## Off-server copy

A dump on the same disk is lost with the disk.

| Step | Who | What |
|------|-----|------|
| 1 | Whoever runs the server | Copy the newest dump and its checksum to another machine or to storage that is not this server. |
| 2 | Same | Confirm the copy is not world-readable. It holds customer data. |
| 3 | Owner | Know where the off-server copy lives, and where the master key lives. They are different places. |

## Monthly restore drill

Do this once before go-live, then monthly.

| Step | What |
|------|------|
| 1 | Create an empty database, for example `stemic_restore_check`. |
| 2 | `scripts/restore-database.sh <dump> <url of that database>`. It checks the checksum and refuses a database that already has tables. |
| 3 | Point a separate API at it, or run `cargo run --bin isp-migrate` against it. Compare schema version, number of tenants, and one ISP closing balance against the last report. |
| 4 | Write down how long it took. That is the real recovery time. |
| 5 | Drop the check database when finished. Do not point the live API at it. |

## If the disk fills

Platform health will not tell you.

| Step | What |
|------|------|
| 1 | Check disk free on the server (the host's own tools). Alert under 20% is a reasonable line. |
| 2 | If the data disk is full, the database will stop accepting writes. New payments and new passes fail. Existing RADIUS sessions keep running until they need the API. |
| 3 | Free space: remove old local dumps beyond the 14 days, old logs, and package caches. Do not delete the newest dump or the master key. |
| 4 | If the database will not start, restore the newest good off-server dump to a new database, run migrations, switch `DATABASE_URL`, restart the API. |
| 5 | Payments that arrived during the gap come back through the payment status check. Confirm unmatched receipts after recovery. |

## If the server is lost

New server, install, restore the newest off-server dump, restore the master key from its separate store, update DNS, restart FreeRADIUS and the API. Routers keep their last config. Nothing on them needs rebuilding for RADIUS.

Daily dumps mean up to a day of loss. WAL archiving is outside this repository. Say that to the owner if a day is too much.

## Check in the code

- Exact cron example is not in this repo. The script names are `scripts/backup-database.sh` and `scripts/restore-database.sh`.
- Answered from the code: `scripts/backup-database.sh` writes locally and deletes dumps older than 14 days. It does not copy off the server; you must.
