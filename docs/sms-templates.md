# SMS templates (English and Swahili)

Status: wording only. Not wired to the sender.
Each line is one SMS: 160 characters or fewer, printable ASCII where the current sender requires it.
Swahili lines avoid accents so they stay inside the GSM 160 limit.
The placeholders `{name}`, `{amount}`, `{code}`, `{until}`, `{plan}` are for you to fill by hand before you send. SMS campaigns send the text exactly as typed and do not fill placeholders, so type the real values in. Receipts, pass and reminder notices are written by the system and do not use these lines.

## Receipts

| Use | English | Swahili |
|-----|---------|---------|
| Payment received | `{name}, we received KES {amount}. Receipt {code}. Thank you.` | `{name}, tumepokea KES {amount}. Risiti {code}. Asante.` |
| Hotspot pass | `Your pass is {code}. Valid until {until}. Connect and enter the code.` | `Nambari yako ni {code}. Inatumika hadi {until}. Unganisha na uiandike.` |

## Reminders

| Use | English | Swahili |
|-----|---------|---------|
| Invoice due | `{name}, invoice of KES {amount} is due on {until}. Pay to stay online.` | `{name}, bili ya KES {amount} inatakiwa {until}. Lipa usikatike.` |
| Plan expiry | `{name}, your {plan} ends on {until}. Renew to keep access.` | `{name}, {plan} inaisha {until}. Sasisha uendelee.` |

## Outage

| Use | English | Swahili |
|-----|---------|---------|
| Site down | `Network issue in your area. We are working on it. We will text when it is back.` | `Mtandao umesitishwa eneo lako. Tunarekebisha. Tutakutumia ujumbe ukiwa tayari.` |
| Site back | `Service is back in your area. Thank you for waiting.` | `Huduma imerudi eneo lako. Asante kwa subira.` |

## Promotions

| Use | English | Swahili |
|-----|---------|---------|
| Bonus data | `{name}, bonus on {plan} until {until}. No extra charge.` | `{name}, bonasi kwenye {plan} hadi {until}. Hakuna malipo zaidi.` |
| Free days | `{name}, {plan} is free until {until}. Enjoy.` | `{name}, {plan} ni bure hadi {until}. Karibu.` |

## Rules

- Do not include full account numbers, passwords, or links you have not approved.
- Do not send a promotion to a number that has opted out.
- Count characters with the values filled in, not with the placeholders.
- If a filled line exceeds 160, shorten the template; do not rely on multipart SMS.
