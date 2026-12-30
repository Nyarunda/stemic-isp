# Domain and wildcard certificate: worked example

Status: an example with a made-up domain (`example-isp.africa`). Replace it with yours. Claude cannot buy or point a
domain or issue a certificate: you (or whoever runs your DNS) do these steps. Background: `docs/host-routing.md`.
Locally you need none of this: `/portal/<slug>` works on the address you already use.

## What you end up with
| Who | Address |
|---|---|
| Platform admin | `admin.example-isp.africa` |
| Your support team | `support.example-isp.africa` |
| OxyWiFi (staff and customers) | `oxywifi.example-isp.africa` |
| Any other ISP you add | `<name>.example-isp.africa` |

## Step 1. Buy the domain
At any registrar. Pick a name you will keep: customers see it.

## Step 2. DNS records (at the registrar or DNS host)
Use the server's public IPv4 address, for example `203.0.113.10`.

| Name | Type | Value |
|---|---|---|
| `admin` | A | `203.0.113.10` |
| `support` | A | `203.0.113.10` |
| `*` (wildcard) | A | `203.0.113.10` |

The wildcard sends every ISP name to the server. The platform decides which ISP an address belongs to.

## Step 3. One wildcard certificate
A wildcard (`*.example-isp.africa`) needs a DNS challenge. With Let's Encrypt and certbot on the server:

    certbot certonly --manual --preferred-challenges dns \
      -d example-isp.africa -d '*.example-isp.africa'

certbot shows a `_acme-challenge` TXT record to add at your DNS host. Add it, wait a minute, press Enter. Renewal
every 60 days needs the same step unless your DNS host has a certbot plugin (then it is automatic). Keep the private key
off the web root and readable only by the web server.

## Step 4. Tell the platform
In the API's environment (the setup script sets these):

    ADMIN_HOST=admin.example-isp.africa
    SUPPORT_HOST=support.example-isp.africa
    ISP_BASE_DOMAINS=example-isp.africa

Restart the API. With none set, everything keeps working at one address.

## Step 5. Give OxyWiFi its address
Sign in as platform admin, open the ISP, use **Web addresses**, choose the name `oxywifi` and the domain. Staff can then
sign in at `oxywifi.example-isp.africa` and customers open the same address for the portal.

## Step 6. Check
- `https://admin.example-isp.africa` shows the padlock and the platform sign-in.
- `https://oxywifi.example-isp.africa` shows OxyWiFi's sign-in; signing in there with another ISP's account is refused.
- A made-up name such as `nobody.example-isp.africa` is refused, not guessed.

## An ISP with its own domain
For example `wifi.oxywifi.co.ke`: they add an A record to your server's IP, you get a certificate for that name
(`certbot certonly --standalone -d wifi.oxywifi.co.ke` or the web server's own certificate tool), and platform staff
attach it by hand after checking they own it.

## Server work is frozen
Installing certbot, opening ports and changing the web server count as server changes. They wait for your go-ahead on the
lab/server freeze; this document is for you to follow when you lift it.
