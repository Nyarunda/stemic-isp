# Deploy review

Status: review only. No change was made.
`deploy/` in this repo is a lab folder, not the pilot installer. The installer is `infrastructure/deploy/pilot-setup.sh`. `docs/pilot-runbook.md` is the on-hardware test script, not a deploy guide.

## What is in `deploy/`

`deploy/lab/3a/systemd/` only: four unit files for a lab fixture (`stemic-3a-fixture`, `stemic-3a-owner`, `stemic-3a-close-only`, `stemic-3a-stop-guard`). No nginx, no TLS, no `.env` handling. Not a production layout. Check in the code what 3a is before treating these units as part of the pilot.

## `infrastructure/deploy/pilot-setup.sh`

Written to be read and run by a person. The header says it has not been run. It installs Postgres, nginx, builds the API, writes `/etc/stemic/stemic.env`, certbot, ufw, and a daily backup. It does not install FreeRADIUS or enable live M-Pesa.

### TLS

- certbot `--nginx` with `--redirect`, so HTTP should bounce to HTTPS after the run.
- Certificate names are `DOMAIN` and optional `SUPPORT_HOST`. Wildcard ISP names are a separate manual DNS challenge, documented at the end of the script. Until that is done, `*.base` has no certificate.
- No HSTS header in the nginx template. Check in the code / on the server after certbot whether it added one. Do not assume it did.

### Security headers (in the template)

Present: `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`, `Referrer-Policy: same-origin`, a Content-Security-Policy (`default-src 'self'`, inline styles allowed, `frame-ancestors 'none'`).

Missing from the template: HSTS, `Permissions-Policy`. CSP allows `'unsafe-inline'` for styles. Check in the code whether the built frontend needs that.

### Proxy and `X-Forwarded-For`

- API binds `127.0.0.1:8787`. nginx is the only public listener intended.
- `TRUSTED_PROXIES=127.0.0.1, ::1` (note the space after the comma). Check in the code whether the parser accepts that space.
- nginx sets `X-Forwarded-For` to `$remote_addr`, not `$proxy_add_x_forwarded_for`. That overwrites any client-supplied value. Correct for a single nginx. Wrong if another proxy sits in front: the real client is then lost, or you must extend `TRUSTED_PROXIES` and the header. `.env.example` shows the append form for a same-host nginx; this script uses the overwrite form. They disagree. Check in the code which the API expects.
- `X-Forwarded-Proto` is set to `$scheme`.

### `.env` permissions

- Directory `/etc/stemic` mode 750, owner root:stemic.
- File mode 640, owner root:stemic. The API user can read it. Others cannot.
- Database passwords also written to `/root/.stemic_app_pw` and `/root/.stemic_mig_pw`, mode 600.
- `umask 077` before the file is created. Re-run keeps the existing file.

Gap: the unit uses `EnvironmentFile=` with no mention of stopping a world-readable replacement. If someone replaces the file and forgets the mode, the unit still starts. Check in the code / on the server after install.

### Firewall

`ufw allow OpenSSH`, `ufw allow 'Nginx Full'`, `ufw --force enable`. Postgres is not opened. API is not opened. That matches bind-to-loopback.

Gap: no limit on SSH source. No fail2ban in this script. Check in the code: nothing else in `deploy/` adds it.

### Other gaps

| Gap | Why it matters |
|-----|----------------|
| Script not rehearsed | Header says so. A first run on the pilot is the rehearsal. |
| Node 20 from NodeSource | README asks for Node 22.12+ or 24. Check in the code whether the frontend build accepts 20. |
| Backup cron uses `PGPASSWORD=` on the cron line | Visible in the crontab to anyone who can read `/etc/cron.d`. Prefer `.pgpass`. |
| No disk or backup check on Platform health | Already stated in `docs/operations.md`. |
| `docs/pilot-runbook.md` | Hardware test script. It assumes FreeRADIUS is installed and mock pay may be on in the lab. It does not cover TLS, headers, or `.env` mode. Do not use it as the deploy checklist. |

## `docs/pilot-runbook.md`

Useful for the one test pass on a router. It does not mention:

- confirming `PORTAL_MOCK_PAYMENTS=false` before any non-lab run
- HSTS or the header set
- who may read `/etc/stemic/stemic.env`
- restoring a backup before go-live (`docs/operations.md` does)

## Check in the code

- `TRUSTED_PROXIES` parser and the space after the comma.
- Whether the API treats `X-Forwarded-For` as a single trusted hop.
- Node version the frontend actually requires.
- What `deploy/lab/3a` is for, so it is not mistaken for production.
