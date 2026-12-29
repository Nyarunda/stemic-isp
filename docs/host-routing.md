# Separate web addresses

Status: built and tested in the sandbox with a simulated browser address. Not yet run behind a real
web server, DNS or certificates.

| Who | Address | Set by |
|---|---|---|
| Platform admin | `admin.stemic.net` | `ADMIN_HOST` |
| Your support team | `support.stemic.net` | `SUPPORT_HOST` |
| Each ISP (staff and customer pages) | `oxywifi.stemic.net` (or `.com`, `.cloud`) | platform staff, per ISP |
| An ISP with its own domain | `www.oxywifi.net` | platform staff, by hand |

## Switching it on
Set `ADMIN_HOST`, `SUPPORT_HOST` and `ISP_BASE_DOMAINS=stemic.net,stemic.com,stemic.cloud` in the API's
environment (the setup script does this). With neither host set, everything works at one address as
before (local development).

## What it enforces
- **Sign-in only on your own address.** Platform staff may sign in at the admin and support addresses
  only. ISP staff may sign in only at their own ISP's address. A wrong address is refused exactly like a
  wrong password, and the audit log records `wrong_address`.
- **An unknown address is refused** (sign-in and any change request), not guessed.
- **A page on one address cannot act for another.** For changes, the browser's origin must be the
  request's own address and one of ours.
- **Cookies stay on their address.** Session cookies are not shared across addresses.
- `GET /api/host` tells the web app which kind of address it is on; on an ISP address, `/portal` and
  `/support` open that ISP's customer pages. The old `/portal/<name>` paths still work.

## Handing out an ISP address
Platform staff open the ISP (ISP organisations) and use **Web addresses**: choose a name and one of the
three domains. Reserved names (admin, support, www, app, api, mail, ...) are refused, and an address
belongs to one ISP. An ISP's own domain is added by hand after you have checked that they own it and
pointed it at the server; automatic DNS checking is not built.

## What you set up outside the code
- DNS: `admin`, `support` and a wildcard record `*.stemic.net` (and `.com`, `.cloud`) pointing at the server.
- A wildcard certificate for each base domain (Let's Encrypt needs a DNS challenge for these) and a
  certificate for each ISP's own domain. The setup script handles admin and support, and prints the
  wildcard steps.

## Links the ISP hands out
Once an ISP has an address (its own domain wins over its Stemic name), invitation emails, the customer
portal link and the support page link all use it. `GET /api/address` returns it to signed-in staff
(`origin` is null when none is set or addresses are not switched on, and the page then uses the
address it is on). Platform staff and platform invitations are not affected.

## Not covered yet
- Platform support staff are not separated from platform admin by address beyond their permissions: both
  addresses admit platform staff; what they can do follows their permissions.
- Automatic certificate issuing and DNS verification for ISP-owned domains.
