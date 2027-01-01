# Note for the independent reviewer: the WireGuard peer sync helper

`deploy/docker/wireguard/sync-peers.sh` (with its systemd timer) was added so that registering a router in
Stemic adds its tunnel peer without anyone editing `wg0.conf`. It is a stop-gap for a pilot or a short test.
It is **not** the privileged executor described in `phase-3d-privileged-executor-design.md` and should not be the
long-term production mechanism unless the reviewer accepts it in writing with its residual risk.

## What it does
- Every 60 seconds, as root on the host: reads non-revoked rows of `isp.wireguard_peers` with
  `docker exec <db> psql` (as the database owner), then runs `wg set` on `wg0` to add, update or remove peers.
- Accepts a peer only if the key is 44-character base64 and the address is a single address in
  `100.96.0.0/16`, never `.0.0`, `.0.1` or `.255.255` (the database enforces the same).
- Changes nothing if the database read fails. Never touches any router. Logs counts to the journal, no keys.

## What it lacks compared with the design
| Design requirement | Helper |
|---|---|
| Dedicated non-login user with only CAP_NET_ADMIN in its own namespace | Runs as root on the host |
| Interface ownership checks (type, namespace, index, name, public key) before every change | Checks only that `wg0` exists |
| Exclusive host lock and a pinned PostgreSQL advisory lock; fail if either is lost | No locks; overlapping runs are possible |
| Fail closed on any uncertainty (bad snapshot, lost lock, timeout) | Fails closed only on an unreadable list |
| Dry-run by default, live only after explicit activation | Live as soon as the timer is enabled |
| Structured audit without keys or secrets | Counts in the system journal only |
| Desired state in the database and a verified applied state, so drift is visible | Desired state only; no applied-state report |
| No caller-selected shell or command strings | Reads database text and builds `wg` arguments from it after format checks |

## Residual risks if it were accepted
- Root on the host is used for a job that needs one capability.
- A compromised or buggy database row that passes the format checks can add a peer with a tunnel address that
  belongs to a different router (the database keeps addresses unique, the helper does not re-check this).
- Anyone who can write to the script or its timer controls the host.

## Owner's choice (for the record)
Use the helper for a short, supervised test only, or wait for the agent. The single RADIUS client for the whole
tunnel network (`radius/clients.conf.example`) is separate and is not part of this concern.
