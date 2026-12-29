# SMS price and bundle proposal (draft)

Status: a draft to negotiate from. Your decision, not code.
No purchase path should be built until you set the price and the collection shortcode.

## Assumptions

- Credits are sold to the ISP (the tenant), not to a subscriber.
- One outbound notice consumes one credit.
- Wholesale cost to you is marked as `COST` below; fill it from your Africa's Talking (or other) invoice.
- Prices are in KES, exclusive of any tax you must add.

## Draft bundles

| Bundle | Credits | Draft price (KES) | Per credit | Notes |
|--------|---------|-------------------|------------|-------|
| Trial | 100 | 150 | 1.50 | One per ISP, so they can test |
| Small | 500 | 600 | 1.20 | Reminders for a small list |
| Medium | 2,000 | 2,000 | 1.00 | |
| Large | 10,000 | 8,000 | 0.80 | |

Replace these numbers. A workable rule of thumb is: price = COST x 1.4 to 2.0, rounded to a clean figure, with a cheaper per-credit rate on larger bundles.

## What to decide

1. Actual `COST` per SMS from the provider, including any sender-ID fee.
2. Whether prices are per ISP or the same for every ISP. The platform page can already record an agreed price per text for each ISP; it is a note and charges nothing.
3. Whether unused credits expire (proposed: no expiry for 12 months, then lapse).
4. A failed send never costs a credit today: a credit is used only when a text is actually sent. Whether credits should expire is not built; decide first.
5. The M-Pesa shortcode that will collect payment. Until this exists, do not build the purchase flow.
6. Who can buy: owner only, or owner and finance.

## Not decided here

- Journal accounts to use.
- Whether critical notices (escalation, outage) can bypass a zero balance. Proposed: no.
