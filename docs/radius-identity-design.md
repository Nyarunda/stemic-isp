# RADIUS router identity: design note

Status: **step 1 built** (setting `RADIUS_SOURCE_CHECK`: `off`, `warn` (default) or `enforce`); step 2 not built. Touches no router.

**Turning it on.** Rebuild both containers (`docker compose up -d --build api radius`). In `warn` the API logs, with ISP and router ids only, each request that did not come from its router's tunnel address, and lets it through. Once the log shows no mismatches for your routers, set `RADIUS_SOURCE_CHECK=enforce` in the server `.env` and recreate the api container. A router with no WireGuard peer is refused in `enforce`. Addresses are compared, never stored or logged.

## What is true today

- A router tells Stemic who it is with the RADIUS attribute `NAS-Identifier`, set on the router as `stemic-<ISP id>-<router id>`. The API parses it (`radius::nas_from_identifier`) and then checks that the router exists, belongs to that ISP and is not retired.
- FreeRADIUS accepts any sender in `100.96.0.0/16` (the WireGuard tunnel range) using **one shared secret** (`deploy/docker/radius/clients.conf.example`).
- The REST calls from FreeRADIUS to the API carry the claimed `nas_identifier` but not the address the packet came from. The API cannot tell which router really sent it.
- Each router has its own tunnel address, recorded in `isp.wireguard_peers.tunnel_ip` (not revoked = current).

## Why it matters

The identifier is a claim, not proof. With one ISP, every router is ours and the worst a wrong claim does is mix up two of our own routers. With two ISPs, a router (or anyone holding the shared secret and a tunnel address) that writes another ISP's id into `NAS-Identifier` could make sessions, counters or logins appear under that ISP. The ids are random UUIDs, so they are not guessable, but they also appear in router scripts and support screens, so secrecy of the id alone is not a control.

## Proposed design, two steps

**Step 1. Bind the claim to the source address (small, no new secrets).**
1. FreeRADIUS adds the packet's source address to both REST bodies (`%{Packet-Src-IP-Address}` as `nas_ip`). One file, `stemic_rest`.
2. In `router_is_ours` (authorize and accounting) the API also requires that `nas_ip` equals the tunnel address of a non-revoked WireGuard peer for that router. A mismatch or a missing address is refused and counted, with the ISP and router ids only (no addresses in logs or audit rows beyond what the peer table already holds).
3. A router with no tunnel peer (for example a lab router reached another way) is refused. That is intended: RADIUS is only offered over the tunnel.
4. Tests: correct address accepted; same identifier from another tunnel address refused; revoked peer refused; missing `nas_ip` refused.

This closes cross-ISP spoofing by anyone who is not also able to send from the victim router's tunnel address, which WireGuard already ties to that router's key.

**Step 2. One RADIUS secret per router (later, only if step 1 is not enough).**
Replace the single `/16` client with per-router clients loaded from the database (FreeRADIUS `clients` from SQL, or a generated `clients.conf`), each with its own secret kept in the sealed secrets store and shown once in the router setup script. Cost: a RADIUS reload when a router is added or its secret rotated, and more moving parts in the container. Benefit: a leaked secret exposes one router, not all.

## Not part of this

- Any router change or connection. The new address field is read from packets the RADIUS container already receives.
- Changing how vouchers, passes or sessions are keyed (done in #318).

## Decisions needed from the owner

1. Approve step 1 as the next PR (recommended; needs the API and RADIUS containers rebuilt).
2. Decide whether step 2 is needed before the second ISP, or only once an ISP asks for it.
3. Confirm every router that will use RADIUS connects through the WireGuard tunnel.
