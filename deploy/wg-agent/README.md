# Installing the WireGuard agent (owner and reviewer only)

**Nothing in this folder has been installed or run by anyone.** These are the files for the reviewed agent
(`docs/wg-agent-build-plan.md`). Installing it is gated on the independent security review and the owner's
written authorisation. Until then the timer helper in `deploy/docker/wireguard/` stays a supervised-test option.

## What you get

`isp-wg-agent` keeps the peers on one dedicated WireGuard interface equal to the routers registered in Stemic:
removals before additions, at most 128 changes per cycle, both locks and the interface identity checked before
every change, the result observed again afterwards, and a stop on anything unexpected. It is in **dry run**
(plans and checks, changes nothing) unless `WG_AGENT_LIVE` holds the exact confirmation text. It does not yet
report "applied" back to Stemic (`docs/wg-agent-reporting-gate.md`).

## Requirements

- A **dedicated** interface named `wg-...` inside its own network namespace. The agent refuses any other
  interface, so it cannot be pointed at the existing `wg0`.
- `wg` from wireguard-tools at an absolute path (default `/usr/bin/wg`).
- PostgreSQL primary reachable from inside that namespace with verified TLS (`verify-full`).
- A dedicated non-login user and group `isp-wg-agent` (not root; the agent refuses to run as root).

## Steps

1. **Build** the agent: `cargo build --release --locked -p isp-wg-agent`, and copy
   `target/release/isp-wg-agent` to `/usr/local/libexec/isp-wg-agent` (root-owned, mode 0755). The binary comes from the normal Rust build; the unit file does not build it, and
   `systemd-analyze verify` will warn that it is missing until you copy it.
2. **User:** `useradd --system --no-create-home --shell /usr/sbin/nologin isp-wg-agent`.
3. **Interface and namespace** (owner, by hand, under the lab rules). Do not reuse `wg0`: the agent refuses it at
   startup (exit 4), so create a new one first. Create namespace `stemic-mgmt`, the
   interface `wg-stemic` inside it with its own private key and the listen port, and the addressing of the
   overlay (`100.96.0.1/16`). The private key stays on the host and is never given to the agent or to Stemic.
4. **Database logins:** review and run `provision-logins.sql.example` as a database administrator, with the
   passwords supplied as variables.
5. **Credentials:** put three files in `/etc/isp-wg-agent/credentials/`, owned by root, mode exactly 0400 (the loader rejects 0600 or anything else, and group- or
   world-writable parent directories; systemd's copy for the service is 0400 as well):
   `database-url` (`postgres://isp_wg_agent:...@host:5432/isp`), `reader-database-url`
   (`postgres://isp_wg_reader:...@host:5432/isp`) and `ca.pem` (the CA that signed the database certificate).
   The URLs must have no query string; TLS is always `verify-full`. Do not put any of this in `agent.env`.
6. **Settings:** copy `agent.env.example` to `/etc/isp-wg-agent/agent.env` (root:isp-wg-agent, 0640) and fill
   in the key, index and namespace read from the interface you created. Leave `WG_AGENT_LIVE` out.
7. **Unit:** copy `isp-wg-agent.service` to `/etc/systemd/system/`, `systemctl daemon-reload`, then
   `systemd-analyze verify` and `systemd-analyze security isp-wg-agent.service` and give the result to the reviewer.
8. **Dry run first:** start the service and read `journalctl -u isp-wg-agent`. Lines look like
   `event=cycle kind=add operations=2 applied=0 verified=false revision=5 observation=3`: counts only, never keys.
   A dry run that plans the changes you expect, cycle after cycle, is the evidence the reviewer needs.
9. **Live** only after the review and your written authorisation: add the confirmation text those documents name
   as `WG_AGENT_LIVE` in `agent.env` and restart. Remove it to return to dry run.

## Exit codes and restarts

0 stopped by a termination signal; 1 a cycle failed (lock lost, host failure, stale or odd snapshot, verification
mismatch); 2 bad settings (not restarted); 4 startup failed (database unreachable, ownership mismatch, lock busy).
Any restart starts from fresh locks and fresh snapshots; the unit waits 30 seconds and gives up after five
failures in ten minutes.

## Removing it

`systemctl disable --now isp-wg-agent`. The interface and peers are left as they are; the agent never deletes
the interface.
