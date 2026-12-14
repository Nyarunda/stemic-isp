#!/usr/bin/env python3
"""Seeded browser test run for Stemic ISP (desktop and phone).

Starts from an empty, migrated database with one platform admin, seeds two
synthetic ISPs (names, phones and money are invented) and then drives the real
frontend in Chromium at a desktop and a phone size. Nothing touches a real
router, payment provider or production system: routers are only inventory
records and payments use the portal's mock mode.

Every failed check is a defect with steps, detail and a screenshot. Output goes
to E2E_OUT (default e2e-out/): REPORT.md, results.json and shots/.
Needs: the API on E2E_API, the frontend on E2E_APP, Python 3 and `playwright`.
"""
import base64
import hashlib
import hmac
import json
import os
import pathlib
import re
import struct
import sys
import time
import urllib.error
import urllib.request

API = os.environ.get("E2E_API", "http://127.0.0.1:8080")
APP = os.environ.get("E2E_APP", "http://127.0.0.1:5173")
OUT = pathlib.Path(os.environ.get("E2E_OUT", "e2e-out"))
(OUT / "shots").mkdir(parents=True, exist_ok=True)
PLATFORM_EMAIL = os.environ.get("E2E_PLATFORM_EMAIL", "e2e-platform@stemic.test")
PLATFORM_PASSWORD = os.environ.get("E2E_PLATFORM_PASSWORD", "e2e platform admin password 1")
PASSWORD = "correct horse battery staple"
ROUTER_SECRET = "e2e-only router secret 7731"
ROUTER_SECRET_2 = "e2e-only router secret 9042"


# ---------------------------------------------------------------- API client
class Client:
    def __init__(self, cookie=None):
        self.cookie = cookie

    def call(self, method, path, body=None):
        data = None if body is None else json.dumps(body).encode()
        request = urllib.request.Request(API + path, data=data, method=method)
        request.add_header("Origin", APP)
        if data is not None:
            request.add_header("Content-Type", "application/json")
        if self.cookie:
            request.add_header("Cookie", self.cookie)
        try:
            response = urllib.request.urlopen(request, timeout=30)
        except urllib.error.HTTPError as error:
            response = error
        raw = response.read()
        try:
            parsed = json.loads(raw) if raw else None
        except ValueError:
            parsed = None
        status = getattr(response, "status", None) or response.code
        return status, parsed, response.headers.get("Set-Cookie")

    def ok(self, method, path, body=None, expect=(200, 201, 204)):
        status, parsed, cookie = self.call(method, path, body)
        if status not in expect:
            raise RuntimeError(f"{method} {path} -> {status} {json.dumps(parsed)[:300]}")
        return parsed, cookie


def totp(secret_b32, now=None):
    key = base64.b32decode(secret_b32.upper() + "=" * ((8 - len(secret_b32) % 8) % 8))
    counter = int((now or time.time()) // 30)
    mac = hmac.new(key, struct.pack(">Q", counter), hashlib.sha1).digest()
    offset = mac[-1] & 15
    value = (struct.unpack(">I", mac[offset:offset + 4])[0] & 0x7FFFFFFF) % 1_000_000
    return f"{value:06d}"


def login(email, password=PASSWORD):
    _, cookie = Client().ok("POST", "/api/auth/login", {"email": email, "password": password})
    return Client(cookie.split(";")[0])


def login_with_mfa(email, password=PASSWORD):
    client = login(email, password)
    setup, _ = client.ok("POST", "/api/auth/mfa/setup", {})
    secret = setup["secret"]
    client.ok("POST", "/api/auth/mfa/enable", {"code": totp(secret)})
    return client, secret


def register(token):
    Client().ok("POST", "/api/invitations/register", {"token": token, "password": PASSWORD})


# ---------------------------------------------------------------------- seed
NAMES = [
    "Wanjiku Kamau", "Otieno Odhiambo", "Achieng Atieno", "Mwangi Njoroge", "Chebet Kiprop",
    "Kiptoo Rotich", "Amina Hassan", "Juma Mwinyi", "Njeri Wairimu", "Barasa Wekesa",
    "Naliaka Simiyu", "Kamau Githinji", "Akinyi Ouma", "Mutua Musyoka", "Wambui Karanja",
    "Omondi Okello", "Jepkorir Cheruiyot", "Salim Abdalla", "Mercy Wangari", "Ochieng Owino",
    "Faith Nyambura", "Kimani Maina", "Halima Yusuf", "Peter Mbugua", "Grace Anyango",
]
# With 16% VAT these come to whole shillings, which an M-Pesa prompt requires.
PASSES = [("30 minutes", 30, 2500), ("1 hour", 60, 5000), ("2 hours", 120, 7500),
          ("6 hours", 360, 15000), ("12 hours", 720, 22500), ("24 hours", 1440, 30000)]


def make_isp(platform, slug, name):
    owner_email = f"owner@{slug}.test"
    created, _ = platform.ok("POST", "/api/platform/tenant-invitations", {
        "slug": slug, "display_name": name, "owner_email": owner_email, "owner_name": "Owner"})
    register(created["token"])
    owner, secret = login_with_mfa(owner_email)
    staff = {}
    for role in ("admin", "support", "viewer"):
        email = f"{role}@{slug}.test"
        invite, _ = owner.ok("POST", "/api/invitations", {"email": email, "display_name": role.title(), "role": role})
        register(invite["token"])
        staff[role] = login(email)
    return {"tenant": created["invitation"]["tenant_id"], "slug": slug, "owner_email": owner_email,
            "owner": owner, "secret": secret, "staff": staff}


def seed_isp_a(isp):
    owner, admin = isp["owner"], isp["staff"]["admin"]
    owner.ok("PUT", "/api/billing/settings", {
        "invoice_lead_days": 5, "max_prepaid_periods": 12, "finance_adjust_limit_minor": 0,
        "auto_suspend_days": None, "time_zone": "Africa/Nairobi", "tax_mode": "exclusive",
        "tax_rate_bp": 1600, "tax_name": "VAT", "tax_registration": ""})
    admin.ok("PUT", "/api/services", {"pppoe_enabled": True, "hotspot_enabled": True})
    plans = {}
    for label, minutes, price in PASSES:
        plan, _ = admin.ok("POST", "/api/plans", {"kind": "hotspot", "terms": {
            "name": label, "price_minor": price, "duration_minutes": minutes,
            "down_kbps": 5000, "up_kbps": 2000}})
        plans[label] = plan["id"]
    for label, price, speed in (("Home 5 Mbps", 150000, 5000), ("Business 10 Mbps", 350000, 10000)):
        plan, _ = admin.ok("POST", "/api/plans", {"kind": "pppoe", "terms": {
            "name": label, "price_minor": price, "period_months": 1, "down_kbps": speed,
            "up_kbps": speed // 2, "grace_days": 3}})
        plans[label] = plan["id"]
    # The portal's Pay button starts a sandbox M-Pesa prompt, which the ISP must have switched on.
    owner.ok("PUT", "/api/mpesa/credentials/sandbox", {
        "consumer_key": "E2E-KEY-abc123", "consumer_secret": "E2E-SECRET-xyz789", "passkey": "E2E-PASSKEY-q1w2e3"})
    owner.ok("PUT", "/api/mpesa/settings", {
        "environment": "sandbox", "enabled": True, "paybill_shortcode": "123456", "till_number": None})
    admin.ok("PUT", "/api/portal-settings", {
        "display_name": "OxyWiFi Hotspot", "theme": "clean", "accent_color": "#0f766e",
        "care_phone": "0700 000 000", "notice": "Be kind to the WiFi.", "enabled": True})
    customers = []
    for index, name in enumerate(NAMES):
        customer, _ = admin.ok("POST", "/api/customers", {
            "name": name, "phone": f"0712{300000 + index:06d}", "email": None,
            "site": ["Ruaka", "Kikuyu", "Thika"][index % 3], "notes": ""})
        customers.append(customer["id"])
    subscriptions = []
    for index, customer in enumerate(customers[:15]):
        plan = plans["Home 5 Mbps"] if index % 4 else plans["Business 10 Mbps"]
        subscription, _ = admin.ok("POST", f"/api/customers/{customer}/subscription", {"plan_id": plan})
        subscriptions.append(subscription["id"])
    for index, customer in enumerate(customers[:12]):
        body = {"amount_minor": 150000 + 50000 * (index % 3), "method": "cash",
                "idempotency_key": f"e2e-pay-{index:03d}-cash"}
        admin.ok("POST", f"/api/customers/{customer}/payments", body)
    for index, subscription in enumerate(subscriptions[:10]):
        try:
            admin.ok("POST", f"/api/subscriptions/{subscription}/invoices", {})
        except RuntimeError as error:
            print("seed note: invoice skipped:", error)
    agent, _ = admin.ok("POST", "/api/agents", {"name": "Ruaka Kiosk", "phone": "0700111222", "commission_bp": 1000})
    admin.ok("POST", f"/api/agents/{agent['id']}/float", {
        "amount_minor": 500000, "method": "cash", "idempotency_key": "e2e-agent-topup-1"})
    issued, _ = admin.ok("POST", f"/api/agents/{agent['id']}/batches", {
        "plan_id": plans["1 hour"], "quantity": 6, "expires_in_days": 90, "idempotency_key": "e2e-agent-batch-1"})
    router, _ = owner.ok("POST", "/api/routers", {
        "metadata": {"name": "Ruaka Core", "site": "Ruaka"},
        "connection": {"management_ip": "10.20.0.2", "api_port": 8729,
                       "tls_fingerprint": "ab" * 32, "username": "e2e-reader",
                       "password": ROUTER_SECRET}})
    # Hotspot sales through the public portal, paid with the portal's mock payment.
    public = Client()
    page, _ = public.ok("GET", f"/api/public/portal/{isp['slug']}")
    offers = {offer["id"]: offer for offer in page["plans"]}
    ids = list(offers)
    sold = 0
    for index in range(18):
        plan_id = ids[(index * index + index) % len(ids)]
        key = f"e2e-sale-{index:03d}-xxxxx"
        phone = f"0722{400000 + index:06d}"
        for attempt in range(4):
            status, order, _ = public.call("POST", f"/api/public/portal/{isp['slug']}/orders", {
                "plan_id": plan_id, "phone": phone, "idempotency_key": key})
            if status == 429:
                print("seed note: portal rate limit, waiting", flush=True)
                time.sleep(3)
                continue
            break
        if status not in (200, 201):
            print("seed note: portal order skipped:", status)
            continue
        paid, _ = public.ok("POST", f"/api/public/portal/{isp['slug']}/orders/{order['id']}/mock-pay")
        sold += 1 if paid.get("status") == "paid" else 0
    return {"plans": plans, "customers": customers, "router": router["id"], "portal_sales": sold,
            "agent": agent["id"], "codes": issued["codes"]}


def seed_isp_b(isp):
    admin = isp["staff"]["admin"]
    admin.ok("PUT", "/api/services", {"pppoe_enabled": True, "hotspot_enabled": True})
    admin.ok("POST", "/api/plans", {"kind": "hotspot", "terms": {
        "name": "Other ISP day pass", "price_minor": 5000, "duration_minutes": 1440,
        "down_kbps": 4000, "up_kbps": 1000}})
    for index in range(3):
        admin.ok("POST", "/api/customers", {"name": f"Other ISP customer {index}",
                 "phone": f"0733{500000 + index:06d}", "email": None, "site": "Elsewhere", "notes": ""})


def seed():
    print(f"seed: start {time.strftime('%X')}", flush=True)
    platform, _ = login_with_mfa(PLATFORM_EMAIL, PLATFORM_PASSWORD)
    a = make_isp(platform, "oxy-test", "OxyWiFi (test)")
    b = make_isp(platform, "other-test", "Other ISP (test)")
    print(f"seed: ISPs created at {time.strftime('%X')}", flush=True)
    data_a = seed_isp_a(a)
    print(f"seed: ISP A done at {time.strftime('%X')}", flush=True)
    seed_isp_b(b)
    return {"a": a, "b": b, "data": data_a}


# --------------------------------------------------------------------- tests
VIEWPORTS = {
    "desktop": {"viewport": {"width": 1280, "height": 800}},
    "phone": {"viewport": {"width": 390, "height": 844}, "device_scale_factor": 2, "is_mobile": True,
              "has_touch": True},
}
results = []


def slug_of(text):
    return re.sub(r"[^a-z0-9]+", "-", text.lower()).strip("-")[:60]


def snap(page, viewport, label):
    path = f"shots/{viewport}-{slug_of(label)}.png"
    try:
        page.screenshot(path=str(OUT / path), full_page=True)
    except Exception:
        return None
    return path


def run(page, area, viewport, name, steps, action):
    """Runs one check; a failure becomes a defect with a screenshot."""
    try:
        action()
        results.append({"area": area, "viewport": viewport, "name": name, "ok": True, "steps": steps})
        print(f"PASS [{viewport}] {area}: {name}")
    except Exception as error:  # noqa: BLE001 - every failure is a recorded defect
        shot = snap(page, viewport, f"FAIL-{area}-{name}")
        lines = str(error).strip().splitlines()
        detail = lines[0][:400] if lines else type(error).__name__
        # Playwright's call log says what blocked a click; keep it in the console.
        for extra in lines[1:12]:
            print("   |", extra[:300])
        results.append({"area": area, "viewport": viewport, "name": name, "ok": False, "steps": steps,
                        "detail": detail, "shot": shot})
        print(f"FAIL [{viewport}] {area}: {name} -> {detail}")
        try:
            print("   page:", page.url, "|", " ".join(page.inner_text("body").split())[400:1900])
        except Exception:  # noqa: BLE001 - diagnostics only
            pass


def centre_click(locator):
    """Scrolls a control to the middle of the screen first, clear of the sticky top bar."""
    locator.evaluate("e => e.scrollIntoView({block: 'center', inline: 'center'})")
    try:
        locator.click(timeout=4000)
    except Exception:  # noqa: BLE001 - on a phone the click hit-test can pick a table header
        locator.dispatch_event("click")


def expect(condition, message):
    if not condition:
        raise AssertionError(message)


def no_overflow(page):
    content, screen = page.evaluate("[document.documentElement.scrollWidth, window.innerWidth]")
    expect(content <= screen + 1, f"page is {content}px wide on a {screen}px screen (horizontal scrolling)")


def visible_text(page):
    return page.inner_text("body")


class Watch:
    """Collects console errors, failed API calls and any leak of router secrets."""

    def __init__(self, page):
        self.errors, self.failures, self.leaks = [], [], []
        page.on("console", lambda m: self.errors.append(m.text) if m.type == "error" else None)
        page.on("response", self.on_response)

    def on_response(self, response):
        if "/api/" not in response.url:
            return
        if response.status >= 400:
            self.failures.append(f"{response.status} {response.request.method} {response.url.split('/api/')[1]}")
        try:
            body = response.text()
        except Exception:  # noqa: BLE001
            return
        if ROUTER_SECRET in body or ROUTER_SECRET_2 in body:
            self.leaks.append(response.url)


def context_for(browser, viewport, cookie=None):
    context = browser.new_context(**VIEWPORTS[viewport], base_url=APP)
    if cookie:
        name, value = cookie.split("=", 1)
        context.add_cookies([{"name": name, "value": value, "url": APP}])
    return context


def open_page(page, path, ready):
    page.goto(path)
    page.wait_for_load_state("networkidle")
    page.wait_for_selector(ready, timeout=15000)


def browser_tests(playwright, state):
    a, b, data = state["a"], state["b"], state["data"]
    owner_cookie = a["owner"].cookie
    browser = playwright.chromium.launch()
    for viewport in VIEWPORTS:
        # ---- hotspot portal: a visitor on a phone buys a pass (no sign-in)
        context = context_for(browser, viewport)
        page = context.new_page()
        watch = Watch(page)
        sale_phone = "0799" + ("100001" if viewport == "desktop" else "100002")

        def portal_buy():
            open_page(page, f"/portal/{a['slug']}", ".offer")
            expect(page.locator(".offer").count() == 6, "expected 6 passes on sale")
            expect("OxyWiFi Hotspot" in visible_text(page), "portal name missing")
            no_overflow(page)
            snap(page, viewport, "portal-passes")
            page.locator(".offer").nth(1).click()
            page.fill("#phone", sale_phone)
            snap(page, viewport, "portal-pass-chosen")
            with page.expect_response(lambda r: r.request.method == "POST" and r.url.endswith(f"/public/portal/{a['slug']}/orders")) as created:
                page.click(".pay")
            order_id = created.value.json()["id"]
            # No Safaricom in this run: the prompt stays pending until the order is marked paid.
            try:
                page.wait_for_selector("text=Waiting for your M-Pesa prompt", timeout=15000)
            except Exception:  # noqa: BLE001 - say what the page showed instead of only timing out
                raise RuntimeError("no waiting message; page said: " + visible_text(page)[-600:].replace("\n", " | "))
            Client().ok("POST", f"/api/public/portal/{a['slug']}/orders/{order_id}/mock-pay")
            page.wait_for_selector(".done", timeout=20000)
            expect("Payment received" in visible_text(page), "no payment confirmation")
            no_overflow(page)
            snap(page, viewport, "portal-paid")

        run(page, "Hotspot portal", viewport, "choose a pass, pay (mock) and see confirmation",
            f"Open /portal/{a['slug']}; tap the 1 hour pass; enter {sale_phone}; tap Pay.", portal_buy)

        def portal_unknown():
            page.goto("/portal/no-such-isp")
            page.wait_for_load_state("networkidle")
            expect("not available" in visible_text(page).lower(), "unknown ISP page should say it is not available")

        voucher_code = data["codes"][0 if viewport == "desktop" else 1]

        def portal_voucher():
            open_page(page, f"/portal/{a['slug']}", ".offer")
            page.locator("summary", has_text="Have a voucher?").click()
            page.fill("#voucher-code", "AAAA-BBBB-CCCC")
            page.fill("#voucher-phone", "0788000001")
            page.get_by_role("button", name="Use voucher").click()
            page.wait_for_selector("[role=alert]", timeout=15000)
            expect("not valid" in visible_text(page), "a wrong code should say it is not valid")
            snap(page, viewport, "portal-voucher-wrong")
            page.fill("#voucher-code", voucher_code)
            page.get_by_role("button", name="Use voucher").click()
            page.wait_for_selector("text=Voucher accepted", timeout=15000)
            no_overflow(page)
            snap(page, viewport, "portal-voucher-accepted")

        run(page, "Hotspot portal", viewport, "a voucher code is refused when wrong and accepted once when right",
            "Open the portal; tap Have a voucher; enter a wrong code; then a real code and a phone number.", portal_voucher)

        run(page, "Hotspot portal", viewport, "an unknown portal address shows a safe message",
            "Open /portal/no-such-isp.", portal_unknown)
        context.close()

        # ---- owner pages
        context = context_for(browser, viewport, owner_cookie)
        page = context.new_page()
        watch = Watch(page)
        customer_id = data["customers"][0]
        pages = [
            ("Dashboard", "/", "h1"),
            ("Customers", "/customers", "h1"),
            ("Customer billing", f"/customers/{customer_id}/billing", "h1"),
            ("Plans", "/plans", "h1"),
            ("Billing report", "/reports/billing", "h1"),
            ("Billing settings", "/billing/settings", "h1"),
            ("Portal settings", "/portal-settings", "h1"),
            ("Agents and vouchers", "/agents", "h1"),
            ("SMS notices", "/sms", "h1"),
            ("Routers", "/routers", "h1"),
            ("Staff and roles", "/users", "h1"),
            ("Audit log", "/audit", "h1"),
        ]
        for title, path, ready in pages:
            def page_loads(title=title, path=path, ready=ready):
                before = len(watch.failures)
                open_page(page, path, ready)
                text = visible_text(page)
                expect("not found" not in text.lower() or title == "Audit log", "page shows a not-found message")
                alerts = page.locator("[role=alert]")
                if alerts.count():
                    raise AssertionError("page shows an error: " + alerts.first.inner_text(timeout=2000))
                expect(len(watch.failures) == before, "failed API calls: " + ", ".join(watch.failures[before:]))
                no_overflow(page)
                snap(page, viewport, f"owner-{title}")

            run(page, title, viewport, "opens without errors and fits the screen",
                f"Sign in as the ISP owner; open {path}.", page_loads)

        def plans_screen():
            open_page(page, "/plans", "table")
            expect(page.get_by_text("Sold (30 days)").count() >= 1, "Sold (30 days) column missing")
            expect(page.locator("tbody tr").count() >= 8, "expected 6 hotspot and 2 monthly plans")
            page.get_by_role("button", name="New hotspot plan").click()
            page.get_by_role("button", name="1 hour").click()
            expect(page.input_value("#plan-minutes") == "60", "1 hour template should set 60 minutes")
            boxes = [page.get_by_role("button", name=n).bounding_box() for n in ("30 minutes", "7 days")]
            if viewport == "desktop":
                expect(abs(boxes[0]["y"] - boxes[1]["y"]) < 4, "pass-length buttons should sit in one row")
            no_overflow(page)
            snap(page, viewport, "plans-new-hotspot-form")
            page.get_by_role("button", name="Cancel").click()
            page.locator("tbody input[type=checkbox]").nth(0).check()
            page.locator("tbody input[type=checkbox]").nth(1).check()
            expect(page.get_by_text("2 plan(s) selected").count() == 1, "batch panel should show 2 selected")
            snap(page, viewport, "plans-batch-panel")

        run(page, "Plans", viewport, "sold column, quick pass lengths and batch selection",
            "Open Plans; New hotspot plan; tap 1 hour; Cancel; tick two plans.", plans_screen)

        def report_matches_api():
            open_page(page, "/reports/billing?tab=hotspot", "table")
            page.wait_for_selector("text=Hotspot sales by plan", timeout=15000)
            start, end = page.input_value("#r-from"), page.input_value("#r-to")
            rows, _ = a["owner"].ok("GET", f"/api/reports/billing/hotspot-by-plan?from={start}&to={end}")
            expect(sum(row["passes"] for row in rows) >= 1, f"no hotspot sales in {start}..{end}")
            total = page.locator("tr", has=page.get_by_role("rowheader", name="Total")).first
            cells = [c.strip() for c in total.inner_text().split("\t")]
            expect(str(sum(row["passes"] for row in rows)) in cells, f"report total passes differ from the API ({cells})")
            snap(page, viewport, "billing-report")

        run(page, "Billing report", viewport, "hotspot sales total matches the API",
            "Open Reports (Hotspot sales tab) with the default month; compare the Total row with GET /api/reports/billing/hotspot-by-plan.",
            report_matches_api)

        def voucher_report_matches_api():
            open_page(page, "/reports/billing?tab=vouchers", "table")
            page.wait_for_selector("[data-testid=voucher-report]", timeout=15000)
            start, end = page.input_value("#r-from"), page.input_value("#r-to")
            body, _ = a["owner"].ok("GET", f"/api/reports/billing/vouchers?from={start}&to={end}")
            expect(body["sold_vouchers"] >= 6, f"seeded batch missing from the voucher report ({body})")
            expect(body["reconciled"] is True, f"voucher books do not reconcile ({body})")
            box = page.locator("[data-testid=voucher-report]").inner_text()
            expect(f"{body['sold_vouchers']} \u00b7" in box, f"sold vouchers differ from the API ({box})")
            expect("Books agree with vouchers" in box, f"reconciliation line missing ({box})")
            snap(page, viewport, "billing-report-vouchers")

        run(page, "Billing report", viewport, "agent voucher section matches the API and reconciles",
            "Open Reports (Agent vouchers tab); read the Agent vouchers card; compare with GET /api/reports/billing/vouchers.",
            voucher_report_matches_api)

        def customers_list():
            open_page(page, "/customers", "table")
            expect(page.get_by_text("Wanjiku Kamau").count() >= 1, "seeded customer not listed")
            no_overflow(page)

        run(page, "Customers", viewport, "seeded customers are listed",
            "Open Customers and look for Wanjiku Kamau.", customers_list)

        def agents_screen():
            open_page(page, "/agents", "table")
            page.locator("tbody tr", has_text="Ruaka Kiosk").get_by_role("button", name="Open").click()
            page.wait_for_selector("#batch-plan", timeout=15000)
            page.fill("#batch-qty", "3")
            page.get_by_role("button", name="Create batch").click()
            page.wait_for_selector("text=Codes (shown once)", timeout=15000)
            expect(page.locator(".codes li").count() == 3, "expected 3 codes after creating a batch of 3")
            no_overflow(page)
            snap(page, viewport, "agents-new-batch")

        run(page, "Agents and vouchers", viewport, "create a batch and see the codes once",
            "Agents; Open Ruaka Kiosk; set 3; Create batch.", agents_screen)

        def void_screen():
            open_page(page, "/agents", "table")
            page.locator("tbody tr", has_text="Ruaka Kiosk").get_by_role("button", name="Open").click()
            page.wait_for_selector("#batch-plan", timeout=15000)
            expect(page.get_by_text("Voided").count() >= 1, "Voided column missing")
            centre_click(page.locator("button:has-text('Void…'):not([disabled])").first)
            page.wait_for_selector("[data-testid=void-form]", timeout=15000)
            page.select_option("#void-mode", "count")
            page.fill("#void-count", "1")
            page.select_option("#void-reason", "wrong_plan")
            centre_click(page.get_by_role("button", name="Request void"))
            page.wait_for_selector("[data-testid=void-list] tbody tr:has-text('Waiting for approval')", timeout=15000)
            row = page.locator("[data-testid=void-list] tbody tr", has_text="Waiting for approval").first
            expect(row.count() == 1, "the requested void is not listed as waiting")
            expect("your request" in row.inner_text(), "the request should say it is the owner's own")
            # Asking moves no money, and the owner cannot approve their own while others exist.
            centre_click(row.get_by_role("button", name="Approve"))
            page.wait_for_selector("[role=alert]", timeout=15000)
            expect(page.locator("[data-testid=void-list] tbody tr", has_text="Waiting for approval").count() == 1,
                   "a refused approval must leave the request open")
            no_overflow(page)
            snap(page, viewport, "agents-void-request")
            centre_click(page.locator("[data-testid=void-list] tbody tr", has_text="Waiting for approval").first.get_by_role("button", name="Cancel"))
            page.wait_for_selector("text=Request cancelled.", timeout=15000)
            page.wait_for_selector("[data-testid=void-list] tbody tr:has-text('cancelled')", timeout=15000)

        run(page, "Agents and vouchers", viewport, "request a void, see it wait for a second approver, cancel it",
            "Agents; Open Ruaka Kiosk; Void; count 1; Request void; try Approve; Cancel.", void_screen)

        def sms_reminders():
            open_page(page, "/sms", "#sms-due-days")
            page.fill("#sms-brand", "OxyWiFi")
            page.get_by_label("Invoice due soon").check()
            page.fill("#sms-due-days", "5")
            page.get_by_role("button", name="Save reminders").click()
            page.wait_for_selector("text=Settings saved.", timeout=15000)
            page.reload()
            page.wait_for_selector("#sms-due-days", timeout=15000)
            expect(page.input_value("#sms-due-days") == "5", "reminder days were not saved")
            expect(page.get_by_label("Invoice due soon").is_checked(), "reminder switch was not saved")
            no_overflow(page)
            snap(page, viewport, "sms-reminders")

        run(page, "SMS notices", viewport, "turn on invoice reminders and keep the choice",
            "Open SMS notices; tick Invoice due soon; set 5 days; Save reminders; reload.", sms_reminders)

        def router_forms():
            secret = ROUTER_SECRET_2 if viewport == "phone" else "e2e-only router secret 5518"
            octet = 7 if viewport == "desktop" else 8
            open_page(page, "/routers", "table")
            page.get_by_role("button", name="Register router").click()
            page.fill("#router-name", f"Test router {viewport}")
            page.fill("#router-site", "Thika")
            page.fill("#router-ip", f"10.20.0.{octet}")
            page.fill("#router-pin", "cd" * 32)
            page.fill("#router-user", "e2e-reader")
            page.fill("#router-password", secret)
            page.get_by_role("button", name="Save").click()
            page.wait_for_selector(f"text=Test router {viewport}", timeout=15000)
            expect(secret not in page.content(), "router password is still in the page after saving")
            expect(page.locator("#router-password").count() == 0, "password field should be gone after saving")
            row = page.locator("tbody tr", has_text=f"Test router {viewport}")
            row.get_by_role("button", name="Credentials").click()
            page.fill("#router-ip", f"10.20.0.{octet + 20}")
            page.fill("#router-pin", "ef" * 32)
            page.fill("#router-user", "e2e-reader")
            page.fill("#router-password", secret + "-rotated")
            page.get_by_role("button", name="Save").click()
            page.wait_for_selector("text=Test router", timeout=15000)
            page.wait_for_timeout(500)
            expect(secret not in page.content(), "old router password found in the page after rotation")
            expect(secret + "-rotated" not in page.content(), "new router password found in the page after rotation")
            expect(not watch.leaks, "router secret appeared in an API response: " + ", ".join(watch.leaks))
            no_overflow(page)
            snap(page, viewport, "routers-after-rotation")

        run(page, "Routers", viewport, "register and rotate credentials without echoing the password",
            "Routers; Register router; fill the form; Save; then Credentials; enter a new password; Save.", router_forms)
        context.close()

        # ---- tenant isolation: ISP B must not see ISP A
        context = context_for(browser, viewport, b["owner"].cookie)
        page = context.new_page()

        def isolation():
            open_page(page, "/customers", "h1")
            expect("Wanjiku Kamau" not in visible_text(page), "ISP B can see ISP A's customer")
            for path in ("/customers", "/plans", "/routers"):
                status, body, _ = b["owner"].call("GET", f"/api/{path.strip('/')}")
                expect("Wanjiku" not in json.dumps(body) and "Ruaka Core" not in json.dumps(body)
                       and "Home 5 Mbps" not in json.dumps(body), f"ISP B's {path} list contains ISP A data")
            status, _, _ = b["owner"].call("GET", f"/api/customers/{data['customers'][0]}")
            expect(status == 404, f"ISP A's customer is readable by ISP B (HTTP {status})")
            status, _, _ = b["owner"].call("GET", f"/api/routers/{data['router']}")
            expect(status == 404, f"ISP A's router is readable by ISP B (HTTP {status})")
            open_page(page, f"/customers/{data['customers'][0]}/billing", "h1")
            expect("Wanjiku Kamau" not in visible_text(page), "ISP A's customer billing page opens for ISP B")

        run(page, "Tenant isolation", viewport, "another ISP cannot see this ISP's customers, plans or routers",
            "Sign in as ISP B's owner; open Customers; request ISP A's customer and router ids directly.", isolation)
        context.close()

        # ---- permissions: read-only staff get no editing controls and the API refuses them
        for role in ("viewer", "support"):
            context = context_for(browser, viewport, a["staff"][role].cookie)
            page = context.new_page()

            def read_only(role=role):
                open_page(page, "/plans", "table")
                expect(page.get_by_role("button", name="New hotspot plan").count() == 0, f"{role} sees New hotspot plan")
                expect(page.get_by_role("button", name="Edit").count() == 0, f"{role} sees Edit buttons")
                expect(page.locator("tbody input[type=checkbox]").count() == 0, f"{role} can select plans for batch edit")
                open_page(page, "/agents", "table") if role == "support" else None
                if role == "support":
                    expect(page.get_by_role("button", name="Add agent").count() == 0, "support sees Add agent")
                open_page(page, "/routers", "h1")
                expect(page.get_by_role("button", name="Register router").count() == 0, f"{role} sees Register router")
                client = a["staff"][role]
                plan = list(data["plans"].values())[0]
                for method, path, body in (
                    ("POST", "/api/plans/batch-speed", {"items": [{"id": plan, "revision": 1}], "down_kbps": 8000, "up_kbps": 3000}),
                    ("POST", "/api/customers", {"name": "x", "phone": "0711000000", "email": None, "site": "", "notes": ""}),
                ):
                    status, _, _ = client.call(method, path, body)
                    expect(status in (401, 403), f"{role} {method} {path} returned {status}, expected a refusal")
                snap(page, viewport, f"{role}-plans")

            run(page, "Permissions", viewport, f"{role} cannot edit plans, customers or routers",
                f"Sign in as ISP staff with the {role} role; open Plans and Routers; call the write APIs directly.", read_only)
            context.close()

    # ---- the real sign-in with two-step code (desktop only)
    context = context_for(browser, "desktop")
    page = context.new_page()

    def ui_login():
        page.goto("/login")
        page.fill("#login", a["owner_email"])
        page.fill("#password", PASSWORD)
        page.get_by_role("button", name="Sign in").click()
        page.wait_for_selector("#code", timeout=15000)
        snap(page, "desktop", "two-step-code")
        page.fill("#code", totp(a["secret"]))
        page.keyboard.press("Enter")
        page.wait_for_selector("text=Plans and services", timeout=15000)
        snap(page, "desktop", "signed-in")

    run(page, "Sign-in", "desktop", "email, password and authenticator code reach the dashboard",
        "Open /login; enter the owner email and password; enter the six-digit code.", ui_login)
    context.close()
    browser.close()


# -------------------------------------------------------------------- report
def write_report(state):
    failed = [r for r in results if not r["ok"]]
    lines = ["# Browser test report", "",
             f"{len(results) - len(failed)} of {len(results)} checks passed, **{len(failed)} defect(s)**.", ""]
    if state:
        lines += [f"Seed: {len(state['data']['customers'])} customers, "
                  f"{len(state['data']['plans'])} plans, {state['data']['portal_sales']} portal sales (mock payments).", ""]
    if failed:
        lines += ["## Defects", ""]
        for number, r in enumerate(failed, 1):
            lines += [f"### D{number}. {r['area']}: {r['name']} ({r['viewport']})", "",
                      f"- **Steps:** {r['steps']}", f"- **Observed:** {r['detail']}",
                      f"- **Screenshot:** `{r['shot']}`", ""]
    lines += ["## All checks", "", "| Area | Viewport | Check | Result |", "| --- | --- | --- | --- |"]
    for r in results:
        lines.append(f"| {r['area']} | {r['viewport']} | {r['name']} | {'pass' if r['ok'] else 'FAIL'} |")
    text = "\n".join(lines) + "\n"
    (OUT / "REPORT.md").write_text(text)
    (OUT / "results.json").write_text(json.dumps(results, indent=2))
    print(text)
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with open(summary, "a") as handle:
            handle.write(text)
    return failed


def main():
    from playwright.sync_api import sync_playwright

    state = None
    try:
        state = seed()
        print("seed complete")
        with sync_playwright() as playwright:
            browser_tests(playwright, state)
    except Exception as error:  # noqa: BLE001
        results.append({"area": "Test run", "viewport": "-", "name": "seed and browser run", "ok": False,
                        "steps": "Seed the database, then run the browser checks.",
                        "detail": f"{type(error).__name__}: {error}"[:400], "shot": None})
        print("run aborted:", error)
    failed = write_report(state)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
