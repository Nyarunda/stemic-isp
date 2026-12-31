# Run Stemic ISP on a server with Docker

Four containers: **db** (PostgreSQL), **migrate** (applies database updates then exits), **api**, and
**web** (serves the app and forwards `/api`, plain HTTP). None publishes a port. HTTPS comes from the
proxy already on the server (below). Nothing here starts FreeRADIUS, touches a router, enables live M-Pesa or
turns on pretend payments. Router changes stay off (the setting is not set), M-Pesa stays sandbox-only.

This has been written and checked for syntax only. **It has not been run.** Read it, run it yourself,
and tell me what fails.

## Before you start
- A server with Docker and the compose plugin.
- DNS: `admin.` and `support.` pointing at the server (done for stemicbilling.net, DNS only).
- This server already runs another system whose Caddy owns ports 80/443. Stemic goes **behind that
  Caddy**; it does not take the ports. Find that proxy's network name:
  `docker inspect docker-https-1 --format '{{json .NetworkSettings.Networks}}'` (the name is the key).

## First run
```
git clone https://github.com/Nyarunda/stemic-isp /opt/stemic
cd /opt/stemic/deploy/docker
BASE_DOMAIN=stemicbilling.net ACME_EMAIL=you@example.com ./make-env.sh
nano .env            # set PROXY_NETWORK=<the network name above>
```
**Copy the `ISP_MASTER_KEYS=` line to a safe place off this server now.** Without it, saved router logins
cannot be opened after a restore.

```
docker compose up -d --build
docker compose ps                # db healthy, migrate Exited (0), api and web Up
```

## Connect HTTPS (edit the existing proxy's Caddyfile)
Add these two blocks **above** the catch-all `https://` block in the proxy's Caddyfile, then reload it:
```
admin.stemicbilling.net, support.stemicbilling.net {
	reverse_proxy stemic-web:80
}
```
```
docker exec <proxy container> caddy validate --config /etc/caddy/Caddyfile
docker exec <proxy container> caddy reload   --config /etc/caddy/Caddyfile
```
Caddy gets certificates for those two names by itself. Check `https://admin.stemicbilling.net/health`.
Customer addresses such as `oxywifi.stemicbilling.net` need a wildcard certificate (DNS challenge) or an
approval endpoint; add them when the first ISP needs one. `/portal/<slug>` works without them.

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
- Inviting people by email is off until a mail relay is set up (`INVITATION_MAIL_FROM`). The first
  platform administrator is created from the command line, so you can still sign in.
- `TRUSTED_PROXIES` is the private network Caddy sits on, so client addresses in logs and rate limits are real.
- RADIUS (hotspot logins) is a separate step and stays frozen until the lab review is done.
