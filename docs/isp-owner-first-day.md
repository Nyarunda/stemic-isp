# First day for a new ISP owner

Status: order of setup, in plain English. Menu names that are not confirmed say "check in the code".
This is for the person who accepted the owner invitation. It is not a server guide.

## Before you start

Platform staff created your organisation and sent you an invitation. You chose your own password and turned on two-step sign-in. You cannot skip two-step sign-in as an owner.

"Ready" means a customer can buy or redeem a pass on your portal, and a test phone can get online, with payments still on sandbox until you say otherwise.

## Order

### 1. Staff

Invite the people who will work in the system. Roles in the product are owner, admin, finance, support, technician, and viewer. You stay the owner. Do not share your login.

Each person gets an invitation, chooses their own password, and turns on two-step sign-in if their role needs it (owner and finance do).

### 2. Plans

Create the passes you sell: a short test plan (one minute is useful in the lab) and the real ones. Price is what the customer pays. Tax mode lives in billing settings. Check in the code for the exact screen name.

### 3. Router

Add the router as a record. The platform does not change the router. On the router page, open RADIUS settings preview, back up the router yourself, and paste the settings on one test hotspot profile.

A router with the wrong identity is refused. Confirm the identity matches before you expect logins to work.

### 4. Hotspot portal

Turn the portal on. Set the display name, the care number, and how many devices one pass may use (1 to 5). "Pause sales when offline" is on by default: if every router is reported unreachable, new purchases stop. Voucher codes still work.

Open the public portal address and confirm the plans show.

### 5. Payments

Leave production off. Sandbox only, until you authorise production in writing. Pretend payments (`PORTAL_MOCK_PAYMENTS`) must be off on this server.

Confirm one sandbox payment end to end before you invite real customers. See `docs/safaricom-golive-checklist.md` when that file is on main. Until then, do not register a production callback.

### 6. SMS

Off until you turn it on. You need a provider login (yours, or the platform's if platform staff set that). Counting of credits is off until platform staff turn it on. A test notice to your own phone is enough for day one.

### 7. First test customer

Add one customer, or redeem one voucher, on a phone you control. Confirm:

- The portal shows your plans.
- A sandbox buy or a voucher creates a pass.
- The phone gets online.
- A second phone is refused if the pass is for one device.

### 8. What "ready" looks like

| Check | Ready |
|-------|--------|
| You can sign in with two-step | Yes |
| At least one plan with a price | Yes |
| Router recorded, RADIUS preview pasted by you | Yes |
| Portal on, plans visible | Yes |
| One test pass online | Yes |
| Production M-Pesa | Still off |
| SMS | Optional for day one |

Go-live checklist on the ISP page lists what is still missing. Platform health is for platform staff, not for you.

## Do not

- Turn on production M-Pesa because sandbox worked.
- Paste router settings from a chat or an email. Use the preview on the router page, after a backup.
- Import old voucher codes. Let the old system run them out. New vouchers go through the normal batch.
- Share the owner login with support staff. Invite them.

## Check in the code

- Exact menu labels for plans, portal settings, and the go-live checklist.
- Whether a new ISP can create a plan before a router exists.
- The public portal address pattern for this deployment.
