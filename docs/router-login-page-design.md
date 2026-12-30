# Router login page (captive portal) branding

Status: **page builder built; putting the page on a router is not built.** Backlog item 4.

## What is built
- `isp_routeros::login_page` builds the guest login page (`login.html`) from the ISP's Portal page settings (name,
  theme, accent colour, notice, care phone), the free trial and remembered-device switches, and a "Buy a pass" link when
  the ISP has a web address. It is pure text in, text out.
- `GET /api/hotspot-login-page` (owner, `tenant.manage`) returns the page. Hotspot portal, **Router login page** tab
  shows a preview (scripts and forms disabled) and a **Download** button. The ISP uploads the file to the router by
  hand: Files, hotspot folder, replace `login.html`. Keep a copy of the old file first.

## Safety rules the builder enforces
- Every value is checked and HTML-escaped (name 1 to 60 characters, notice at most 280, `#rrggbb` accent, a fixed theme
  list, https pay link without spaces or quotes). A value containing `$` is refused, because the router expands `$(...)`
  in login pages as its own variables.
- The page loads nothing from outside (no images, fonts or scripts from other sites) and carries a content policy that
  forbids it. It holds no password, token, key or customer data.
- One box takes the pass code as both user name and password, as the voucher login expects. The trial button sends the
  user name and password `trial`; the reconnect button sends the device's own address (`$(mac)`) as the user name.
- The design is Stemic's own. It does not copy another product's page, wording or branding.

## What is not built (and why)
Writing `login.html` to a router is a router write by a different channel (a file upload, not an API command). It
needs: a file-transfer path with TLS and a pinned certificate, a backup of the existing file, a read-back hash check,
the same write switches, owner plus MFA approval and a run record, like repair hotspot. It waits for the independent
lab security review and the owner's written authorisation. Until then the ISP uploads the file themselves.

## Owner decisions
1. Should the page carry the ISP's logo? (It needs an image hosted by Stemic or inlined; not built, to keep the page
   free of outside loads.)
2. Languages: English only for now; Swahili strings can be added to the builder.
