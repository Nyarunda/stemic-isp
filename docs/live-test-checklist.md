# Live test checklist (newest features)

Status: a script to follow on your server. Docs only. Do not treat a pass here as permission to turn production payments on.
Where a click path is not confirmed in the code, it says "check in the code".

Pilot: OxyWiFi. Sign in as the ISP owner unless a step says otherwise.

## 1. Pause sales when offline

From `backend/api/src/routes/portal.rs`.

- Switch: portal settings, `pause_when_offline`. Default on.
- Paused only when the ISP has at least one non-retired router and every one of them has an open "unreachable" incident.
- No routers means never paused.
- One healthy router means not paused, even if another is down.
- Voucher codes still work while sales are paused.

| Step | What to do | You should see | Failure looks like |
|------|------------|----------------|--------------------|
| 1.1 | Portal settings. Confirm "pause when offline" is on. Save. | Setting saved. | Save refused, or the switch is missing. Check in the code for the exact label. |
| 1.2 | Open the public portal with no router unreachable. | Plans listed. Buy button works. No pause notice. | Notice shows while a router is up. |
| 1.3 | Mark every router unreachable (or wait for the incident). Refresh the portal. | Notice: new purchases paused because the network is down. Pay button disabled. | Orders still start. |
| 1.4 | Try to start an order anyway (if the button is forced). | Refused: "Passes cannot be bought right now because the network is down. Please try again soon." | A pending order is created. |
| 1.5 | Redeem a valid voucher on the same page. | Redeem still works. | Redeem is blocked too. |
| 1.6 | Turn the switch off. Refresh. | Orders accepted again even while routers are down. | Still paused. |
| 1.7 | Clear the incidents (or recover a router). Switch back on. | Sales resume. | Still paused after one router is healthy. |

## 2. SMS campaigns

From `docs/operations.md`.

- Needs customer-manage permission.
- 160 characters. One message to all customers, or to hotspot buyers of the last 90 days.
- Opt-out list, daily cap, 8am-8pm window, and the provider login all apply.
- A number is texted once per campaign. Over 2000 numbers is refused.
- Audit stores the group and the count only, never the text.

| Step | What to do | You should see | Failure looks like |
|------|------------|----------------|--------------------|
| 2.1 | SMS campaigns in the menu. | List of campaigns and a way to save a template. | Menu missing for an owner. |
| 2.2 | Save a template under 160 characters. | Template saved. | Accepted over 160, or rejected under 160. |
| 2.3 | Start a campaign to a small test group (or all, if the ISP is tiny). | Campaign created. Count shown. | Text appears in the audit detail. |
| 2.4 | Opt a number out, then campaign again. | That number is skipped. | Opted-out number still receives. |
| 2.5 | Try a campaign over 2000 numbers (or confirm the cap in the UI). | Refused. | Accepted. |
| 2.6 | Try outside 8am-8pm if you can control the clock, or note the window. | Held and retried inside the window, not dropped. | Sent at night. |

## 3. SMS credits and who sends

From `docs/operations.md`.

- Platform staff add credits (1 to 100000) and turn counting on.
- Counting is off by default. At zero with counting on, notices are skipped with reason "no credits".
- Each ISP uses its own provider login, or yours (`SMS_PLATFORM_USERNAME` and `SMS_PLATFORM_API_KEY`, both or neither).
- Buying credits by M-Pesa is not built.

| Step | What to do | You should see | Failure looks like |
|------|------------|----------------|--------------------|
| 3.1 | As platform staff, open the ISP, SMS credits. | Balance and a counting switch. Counting off. | Card missing. |
| 3.2 | Add a small number of credits. Turn counting on. | Balance rises. ISP sees it on SMS notices. | Balance does not change, or ISP cannot see it. |
| 3.3 | Send one test notice. | Balance drops by one. | No drop, or drops by more than one. |
| 3.4 | Set balance to zero (or use them up). Send again. | Skipped, reason "no credits". | Sent anyway. |
| 3.5 | Choose "Your provider" only if both platform env vars are set. Restart was required. | Sends through the platform login. | Sends through the ISP login, or fails with a secret error. |

## 4. Devices per pass

From `portal.rs`. Setting `devices_per_pass`, 1 to 5, default 1.

| Step | What to do | You should see | Failure looks like |
|------|------------|----------------|--------------------|
| 4.1 | Portal settings. Set devices per pass to 2. Save. | Saved. Public page says one pass works on up to 2 devices. | Save refused, or the page does not mention devices. |
| 4.2 | Try 0 and 6. | Refused: "a pass can be used on 1 to 5 devices". | Accepted. |
| 4.3 | Buy or redeem a pass. Connect a second device. | With the setting at 2 the second device connects and shares the first device's end time; a third is refused. With 1 the second is refused. A device that already connected keeps working. | Second device accepted when the setting is 1, or refused when it is 2. |

## 5. Customer CSV import

From `docs/operations.md`.

- Customers, then Import from CSV.
- Columns: `name` and `phone` required; `email`, `site`, `notes` optional.
- Up to 500 customers or 400 KB.
- "Check the file" adds no one. "Add these customers" only when every row is good.
- A live duplicate phone, or a repeat in the file, is a bad row. Same file twice adds nobody.
- Audit stores the count only. No router write, no text.

| Step | What to do | You should see | Failure looks like |
|------|------------|----------------|--------------------|
| 5.1 | Upload a two-row file with name and phone. Check the file. | Both rows good. Nobody added yet. | Customers appear before you confirm. |
| 5.2 | Add these customers. | Two customers. Audit has the count only. | Half the file added, or names in the audit. |
| 5.3 | Upload the same file again. Check. | Both rows bad (duplicate phone). Add does nothing. | Duplicates created. |
| 5.4 | A row with a bad phone, and a file over 400 KB or 500 rows. | Listed as bad, or refused. Nothing added. | Partial import. |

## 6. Collapsible sidebar

From `frontend/src/layouts/AppShell.vue`. Preference key `stemic-sidebar` in local storage.

| Step | What to do | You should see | Failure looks like |
|------|------------|----------------|--------------------|
| 6.1 | Click the sidebar toggle (button labelled "Toggle sidebar") in the header. | Sidebar narrows. Labels hide or shrink. Page content widens. | No change, or the page jumps with no animation. Check in the code for the exact control. |
| 6.2 | Reload the page. | Stays collapsed. | Resets to wide. |
| 6.3 | Expand again. Reload. | Stays wide. | Sticks on collapsed. |
| 6.4 | On a phone-width window. | Check in the code: sidebar may stack full width instead of collapsing. | Desktop collapse breaks the phone layout. |

## Check in the code

- Menu labels, answered from the code: "SMS campaigns" in the menu, a "New campaign" button on that page, the SMS credits card on the platform page for an ISP, and an import button on the Customers page.
- Answered from the code: `devices_per_pass` is enforced at RADIUS authorize and read at each login. Lowering it later never removes devices already added. A campaign outside 08:00 to 20:00 Nairobi time is held and retried (about every 30 minutes), not dropped.
- How a router is marked unreachable in the UI (incident vs health).
