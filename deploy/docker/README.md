# Run Stemic ISP on a server with Docker

Four containers: **db** (PostgreSQL, not reachable from outside), **migrate** (applies database updates
then exits), **api**, and **web** (Caddy: serves the app, gets HTTPS certificates, forwards `/api`).
Only ports 80 and 443 are open. Nothing here starts FreeRADIUS, touches a router, enables live M-Pesa or
turns on pretend payments. Router changes stay off (the setting is not set), M-Pesa stays sandbox-only.

This has been written and checked for syntax only. **It has not been run.** Read it, run it yourself,
and tell me what fails.

## Before you start
- A server with Docker and the compose plugin (`docker compose version`).
- DNS: `admin.`, `support.` and `*.` pointing at the server (already added for stemicbilling.net, DNS only).
- A Cloudflare API token limited to **Zone > DNS > Edit** on your domain only. Create it in the
  Cloudflare dashboard (My Profile > API Tokens). It is only used to prove you own the domain so a
  wildcard certificate can be issued. Keep it out of chat and out of git.
- Firewall: allow SSH, 80 and 443 only (`ufw allow OpenSSH; ufw allow 80,443/tcp; ufw enable`).

## First run
```
git clone https://github.com/Nyarunda/stemic-isp /opt/stemic
cd /opt/stemic/deploy/docker
BASE_DOMAIN=stemicbilling.net ACME_EMAIL=you@example.com ./make-env.sh
nano .env            # paste the Cloudflare token after CLOUDFLARE_API_TOKEN=
```
**Copy the `ISP_MASTER_KEYS=` line to a safe place off this server now.** Without it, saved router logins
cannot be opened after a restore.

```
docker compose up -d --build     # first build takes several minutes
docker compose ps                # db healthy, migrate Exited (0), api and web Up
docker compose logs web | tail   # look for "certificate obtained"
```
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
- Backup: `./backup.sh` (schedule daily with cron, copy a recent file off the server). Restore and the
  monthly restore check: `docs/operations.md`. Restoring needs the master key from your off-server copy.
- Stop: `docker compose down` (the data volume stays; `down -v` would delete it, never use it).

## Settings you may add to `.env` later (not set now)
Names only; see `.env.example` and the docs for each: SMS (`SMS_ENABLED`), `PUBLIC_BASE_URL` and
`DARAJA_SANDBOX_BASE_URL` for the M-Pesa sandbox, `RADIUS_DISCONNECT_WORKER=1`. After editing `.env`,
add the name under `api: environment:` in `compose.yaml` and run `docker compose up -d`.

## Notes
- Invitation links are shown on screen for you to pass on yourself (`INVITATION_MANUAL_DELIVERY`),
  because the container has no mail program.
- `TRUSTED_PROXIES` is the private network Caddy sits on, so client addresses in logs and rate limits are real.
- The web image builds Caddy with the Cloudflare DNS module (`xcaddy`), needed only for the wildcard
  certificate. It downloads that module at build time.
- RADIUS (hotspot logins) is a separate step and stays frozen until the lab review is done.
