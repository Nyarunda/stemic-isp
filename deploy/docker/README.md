# Run Stemic ISP on a server with Docker

Four containers: **db** (PostgreSQL), **migrate** (applies database updates then exits), **api**, and
**web** (serves the app, gets HTTPS certificates by itself, and forwards `/api`). Nothing here starts
FreeRADIUS, touches a router, enables live M-Pesa or turns on pretend payments. Router changes stay off (the
setting is not set), M-Pesa stays sandbox-only.

This has been written and checked for syntax only. **It has not been run.** Read it, run it yourself,
and tell me what fails.

## Before you start
- A server with Docker and the compose plugin, and **ports 80 and 443 free** (nothing else listening:
  `ss -ltnp | grep -E ':(80|443) '` prints nothing).
- DNS: `admin.`, `support.` and each ISP's name pointing at this server's address, DNS only (not proxied).
- A real `ACME_EMAIL` (Let's Encrypt sends expiry notices there).

## First run
```
git clone https://github.com/Nyarunda/stemic-isp /opt/stemic
cd /opt/stemic/deploy/docker
BASE_DOMAIN=stemicbilling.net ACME_EMAIL=you@yourdomain.com ./make-env.sh
```
**Copy the `ISP_MASTER_KEYS=` line to a safe place off this server now.** Without it, saved router logins
cannot be opened after a restore.

```
docker compose up -d --build
docker compose ps                # db healthy, migrate Exited (0), api and web Up
```

## HTTPS
Nothing to edit. Caddy asks the API "is this name ours?" before it requests a certificate, and the API says
yes only for `admin.`, `support.` and addresses added to an ISP under Web addresses. Any other name is refused,
so strangers cannot make the server request certificates. The first visit to a new address takes a few
seconds while its certificate is issued. Check `https://admin.stemicbilling.net/api/health/ready`.
`/api/internal/*` is not reachable from the internet.

### Moving from another proxy (like the ERP's Caddy)
1. Stop that proxy (it frees ports 80/443). Stemic's addresses are down until step 3.
2. Add `COMPOSE_FILE=compose.yaml:compose.https.yaml` to `.env` (new installs get it from `make-env.sh`) and remove `PROXY_NETWORK`.
3. `git pull`, then `docker compose up -d --build`.
If you ever need Stemic behind another proxy instead, use `compose.behind-proxy.yaml` (read its header).

Then create the first platform administrator (the password is typed, not shown, and not saved):
```
read -rs -p "Admin password: " ISP_ADMIN_PASSWORD; echo; export ISP_ADMIN_PASSWORD
docker compose run --rm -e ISP_ADMIN_PASSWORD migrate isp-migrate create-platform-admin --email you@example.com --name "Your Name"
unset ISP_ADMIN_PASSWORD
```
To give an ISP its first owner while invitation email is off (the ISP must already exist with its web address):
```
read -rs -p "Owner password: " ISP_OWNER_PASSWORD; echo; export ISP_OWNER_PASSWORD
docker compose run --rm -e ISP_OWNER_PASSWORD migrate isp-migrate create-isp-owner --slug oxywifi --email OWNER_EMAIL --name "OWNER NAME"
unset ISP_OWNER_PASSWORD
```

Open `https://admin.stemicbilling.net`, sign in, set up two-step sign-in when asked, and check
**Platform health**.

## Everyday
- Update: `git pull && docker compose up -d --build` (migrations run first, automatically).
- Logs: `docker compose logs -f api`.
- Backup from the screen: Platform health > Backups > "Back up now" records a request; `./backup-watch.sh` (schedule it every minute: `* * * * *  cd /opt/stemic/deploy/docker && ./backup-watch.sh >> /var/log/stemic-backup.log 2>&1`) carries it out by running `./backup.sh`. The app never runs a dump itself and has no access to the database owner or the dumps.
- Backup: `./backup.sh` (schedule daily with cron, copy a recent file off the server). Each good run also records its time and size in `/var/lib/stemic-backup-status/last-backup`, which Platform health shows as "Recent database backup" (it warns after 36 hours; it does not prove a restore works or that a copy is off the server). Restore and the
  monthly restore check: `docs/operations.md`. Restoring needs the master key from your off-server copy.
- Stop: `docker compose down` (the data volume stays; `down -v` would delete it, never use it).

## Settings you may add to `.env` later (not set now)
Names only; see `.env.example` and the docs for each: SMS (`SMS_ENABLED`), `PUBLIC_BASE_URL` and
`DARAJA_SANDBOX_BASE_URL` for the M-Pesa sandbox, `RADIUS_DISCONNECT_WORKER=1`. After editing `.env`,
add the name under `api: environment:` in `compose.yaml` and run `docker compose up -d`.

## Notes
- Inviting people by email is off until a mail relay is set up (`INVITATION_MAIL_FROM`). The first
  platform administrator is created from the command line, so you can still sign in.
- `TRUSTED_PROXIES` is the private network Caddy sits on, so client addresses in logs and rate limits are real.
- RADIUS (hotspot logins) is a separate step and stays frozen until the lab review is done.

## RADIUS (for routers, over the tunnel)
Do this only after the tunnel is up (`wireguard/README.md`) and you have decided the lab freeze allows a test
router. It answers one question for the API ("may this login in?") and keeps usage counters; it never changes a router.
```
cp radius/clients.conf.example radius/clients.conf
sed -i "s|REPLACE_WITH_A_LONG_RANDOM_SECRET|$(openssl rand -base64 24)|" radius/clients.conf   # one entry covers every router on the tunnel
nano .env                           # change COMPOSE_FILE to compose.yaml:compose.https.yaml:compose.radius.yaml
docker compose up -d --build radius
docker compose logs --tail 20 radius
```
It listens on 100.96.0.1 UDP 1812 and 1813 only (the tunnel must be up before it starts, or Docker cannot bind that address). Monthly (PPPoE) customers' logins reach it as PAP, so the router's
PPP profile must send PAP; sessions that use CHAP cannot be checked by this setup. Then follow
`docs/freeradius-single-router-test.md` from step 4. `RADIUS_AUTH_TOKEN` is already in `.env`; do not paste it anywhere.

