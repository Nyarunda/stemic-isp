# Safaricom go-live checklist

Status: what to gather before asking for production. Docs only.
Production stays off until the owner authorises it in writing. Do not register production URLs, do not paste production keys, and do not turn the production callback on as part of this list.

No phone numbers, keys, or passwords belong in this file or in git.

## Order of work

| # | Step | Who | Done when |
|---|------|-----|-----------|
| 1 | Confirm the pilot paybill and the shortcode are the ones Safaricom will enable. Write them in your own notes, not in git. | Owner | Shortcode matches the Safaricom letter. |
| 2 | Confirm the public HTTPS address of this system. Callbacks will use it. | Owner + whoever runs the server | Address is HTTPS and stable. |
| 3 | Sandbox only: create the sandbox callback token in the app. Register the sandbox URL with Safaricom if they still require it. | Owner | Sandbox token exists. Production token does not. |
| 4 | Run one sandbox payment end to end. Receipt stored as a claim. Money credited only after the status check matches. | Owner | One matched sandbox receipt. One unmatched claim that did not credit. |
| 5 | Collect what Safaricom will ask for: business registration, KRA PIN, director ID, the paybill application, the callback URL they must whitelist, and the source IPs they will call from. Their list wins over this one. | Owner | A folder outside git with the copies. |
| 6 | Ask Safaricom, in writing, for the production source addresses. Do not guess. The app refuses production callbacks while the allow-list is empty, and refuses very wide ranges. | Owner | Written list from Safaricom. |
| 7 | Decide the production allow-list (narrow). Do not save it yet. | Owner | List written down, not entered. |
| 8 | Written authorisation from the owner: "production M-Pesa may be turned on for this paybill on this date." | Owner | Signed note, dated. |
| 9 | Only after step 8: create the production callback token, enter the allow-list, register the production URL. | Owner | Production path exists. Sandbox still works. |
| 10 | One small live payment. Confirm the receipt, the credit, and the pass. Then stop and review. | Owner | One live success, written down. |

## Stays off until step 8

- Production callback token.
- Production IP allow-list saved in the app.
- Production URL registration with Safaricom.
- `PORTAL_MOCK_PAYMENTS` must be off on this server. Pretend pay is not a production path.
- STK production callbacks are refused in the current code (sandbox only). Check in the code before relying on STK in production. C2B confirmation is the path that is built.

## Do not

- Put keys, tokens, or the allow-list in git, in chat, or in an audit export.
- Register production because sandbox worked.
- Import old vouchers into the new system. Redeeming them would book revenue twice; old codes run out in the old system.

## Check in the code

- Exact screen names for callback token and allow-list.
- Whether production STK is still refused.
- The oldest `docs/mpesa-readiness-audit.md` is stale. Do not use it as the gap list.
