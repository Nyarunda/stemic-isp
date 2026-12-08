# Seeded browser tests

`run.py` seeds two synthetic ISPs through the real API (staff roles, plans, 25 customers,
payments, invoices, a router record, mock-paid portal sales), then drives the real
frontend in Chromium at desktop (1280x800) and phone (390x844) sizes. Output: `REPORT.md`
(defects with steps, observation, screenshot), `results.json`, `shots/`.

Run it from GitHub Actions: workflow "Browser tests (seeded)" -> Run workflow; download the
`e2e-report` artifact. Nothing contacts a real router, M-Pesa or production: payments are
the portal's mock mode and routers are inventory records only.

Locally (needs the API on :8080 with `PORTAL_MOCK_PAYMENTS=true`, the frontend on :5173,
a platform admin `e2e-platform@stemic.test`, and `pip install playwright`): `python3 e2e/run.py`.
