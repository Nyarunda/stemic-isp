# FreeRADIUS templates (not installed, not run)

These files are templates for the server you will test on later. Nothing in
this repository installs, starts or connects them. They only ask the Stemic API
the question described in `docs/radius-integration.md`.

Files
- `mods-available-rest`: the `rest` module, pointed at the local API.
- `sites-available-stemic`: a site that accepts a login only when the API says yes.
- `clients.conf.example`: one entry per router, each with its own secret.
- `mikrotik-hotspot.rsc.example`: what the router side looks like (a reference to
  read, not a script to paste: router changes need your approval).

Set `RADIUS_AUTH_TOKEN` (at least 32 random characters) for the API and the same
value in the `rest` module. The API refuses everything until it is set.
