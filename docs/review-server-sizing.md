# Pilot server sizing and operations notes

Status: input for the next ops PR. Not a config change.
Builds on `docs/operations.md`. No code was changed.

## Shape of the pilot

One API process, one Postgres, FreeRADIUS on the same host or beside it, a handful of staff, one ISP (OxyWiFi), hotspot plus a few monthly customers. RADIUS authorize is the latency-sensitive path.

## Connections

| Pool | Suggestion for the pilot | Why |
|------|--------------------------|-----|
| API → Postgres | 10–20 | Short transactions, `set_config` per request |
| RADIUS worker / internal posts | share the API pool | Do not open a second unbounded pool |
| PgBouncer | not required yet | Add in transaction mode if authorize latency climbs. See notes: statement pooling is incompatible |
| Postgres `max_connections` | 50 is enough | Leave headroom for migrations and a restore check |

sqlx prepared statements need PgBouncer ≥ 1.21 and `max_prepared_statements`, or prepared statements disabled, if you add a pooler later.

## Memory

| Piece | Pilot size |
|-------|------------|
| API | 256–512 MB limit | Rust binary is small; headroom for spikes |
| Postgres | About 25% of RAM for `shared_buffers`: roughly 512 MB on a 2 GB box, 1 GB on a 4 GB box | The first draft said 1 GB on a 2 GB box, which is half the RAM and leaves too little for the OS and FreeRADIUS |
| FreeRADIUS | 128 MB is enough for the pilot | |
| Whole server | 2 GB minimum, 4 GB comfortable | 2 GB works if nothing else is chatty |

## Disk and backups

- Database is the only thing that must survive. Master key is not in the database (`operations.md`).
- Daily `scripts/backup-database.sh`, 14 days local, one copy off the server, mode 0600.
- Rehearse `scripts/restore-database.sh` once before go-live and write down the time.
- WAL archiving is optional for the pilot. Daily dumps mean up to a day of loss. Say that to the owner.

## Monitoring (for the ops PR)

Worth adding, in this order:

1. API process up, and `/health` or the existing platform health page.
2. Postgres accepting connections, and schema version.
3. Disk free (alert under 20%).
4. Outbox lag (oldest unpublished `outbox_events` age). Mentioned as a desired ops item.
5. Backup age (last successful dump older than 26 h).
6. RADIUS: failed authorizes per minute, only if FreeRADIUS logs are already collected.

Platform health already does not check disk, memory, certificate expiry, or backups. Do not pretend it does.

## What not to size for yet

- Multi-tenant load.
- PgBouncer.
- A second API instance.
- Router-write workers.
