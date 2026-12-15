# Online now, blocked devices and the portal advert

Status: built and tested in the sandbox. Not yet run against a real router.

## Online now (staff menu: Online now)
- Shows hotspot devices and monthly customers connected, as the routers last reported (accounting
  reports every few minutes, so up to about 20 minutes old). Needs the updated FreeRADIUS accounting
  template (`infrastructure/freeradius/mods-available-rest` now sends the device address); reload FreeRADIUS.
- **End session** queues a disconnect. It is only sent if the sender is on (`RADIUS_DISCONNECT_WORKER=1`)
  and the router has a saved disconnect target; see `radius-integration.md`. Otherwise it waits and the
  session ends at the next hourly re-check or its own timeout.
- Viewing needs customer read access; ending and blocking need customer manage access.

## Blocked devices
- Block from a session row, or by typing a device address. The address is turned into the same keyed
  one-way code used for voucher devices and is not stored or shown; the list shows the first 8
  characters of the code and a note you add.
- A blocked device is refused at its next login (hotspot or monthly), with the same answer as any other
  refusal. Its running sessions are queued for disconnect where possible. Unblock removes it.
- Blocking is per ISP.

## Portal advert
- In **Hotspot portal** settings: a picture address, an optional link and a short description.
- Addresses must be `https://`, without spaces, quotes, angle brackets or user info. A link needs a picture.
- The picture loads from the address you give, so that host sees the customer's IP address (no referrer
  is sent). If your web server sends a Content-Security-Policy, its `img-src` must allow `https:`; the
  setup script's default does.
- The link opens in a new tab with `noopener noreferrer sponsored`.

## Not built
- Per-pass extra devices, SMS campaigns, SMS credits and sender names, and pausing sales when a site is
  offline (compared with other WiFi billing services; see the backlog).
