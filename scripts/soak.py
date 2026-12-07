#!/usr/bin/env python3
"""Sustained load, abuse and recovery test for a running isp-api.

Standard library only; runs on the same machine as the API (it reads the
API's memory and CPU from /proc). Phases:

  setup      platform admin with MFA, N ISPs, each owner with MFA, accounts
  steady     mixed reads and journal posts across all ISPs for --minutes
  flood      sign-in flood from many sources (needs TRUSTED_PROXIES=127.0.0.1)
  cancel     sign-ins whose clients disconnect before the reply
  pool       far more concurrent DB requests than pool connections
  finance    concurrent duplicate postings and concurrent reversals
  recovery   idle, then memory and CPU compared with the steady phase

Each check prints PASS or FAIL; the exit code is non-zero if any check
fails. A JSON summary is written with --json.

  python3 scripts/soak.py --pid <api pid> --email E --password P --minutes 30
"""
import argparse
import base64
import hashlib
import hmac
import http.client
import json
import os
import random
import socket
import statistics
import struct
import subprocess
import threading
import time
import uuid

HOST, PORT = "127.0.0.1", 8080
ORIGIN = os.environ.get("APP_ORIGIN", "http://127.0.0.1:5173")
CLK_TCK = os.sysconf("SC_CLK_TCK")
PAGE_KIB = os.sysconf("SC_PAGE_SIZE") // 1024
PASSWORD = "soak owner password 1"
ARGON2_MIB = 19  # m=19456 KiB per hash in progress

failures = []
summary = {"checks": {}, "phases": {}}


# ---------------------------------------------------------------- helpers
def check(name, ok, detail=""):
    print(f"{'PASS' if ok else 'FAIL'}: {name}{' - ' + detail if detail else ''}", flush=True)
    summary["checks"][name] = {"ok": bool(ok), "detail": detail}
    if not ok:
        failures.append(name)


def rss_mib(pid):
    with open(f"/proc/{pid}/statm") as f:
        return int(f.read().split()[1]) * PAGE_KIB / 1024


def cpu_seconds(pid):
    with open(f"/proc/{pid}/stat") as f:
        fields = f.read().rsplit(")", 1)[1].split()
    return (int(fields[11]) + int(fields[12])) / CLK_TCK


def threads_of(pid):
    with open(f"/proc/{pid}/status") as f:
        for line in f:
            if line.startswith("Threads:"):
                return int(line.split()[1])
    return -1


def db_connections():
    """Connections held by the runtime role, when psql and PG* env are set."""
    try:
        out = subprocess.run(
            ["psql", "-tAc", "SELECT count(*) FROM pg_stat_activity WHERE usename = 'isp_app'"],
            capture_output=True, text=True, timeout=5,
        )
        return int(out.stdout.strip()) if out.returncode == 0 else None
    except (OSError, ValueError, subprocess.SubprocessError):
        return None


def pct(values, p):
    if not values:
        return float("nan")
    values = sorted(values)
    return values[max(0, min(len(values) - 1, round(p / 100 * (len(values) - 1))))]


def latency_line(values):
    return (f"n={len(values)} p50={pct(values, 50):.2f} ms p95={pct(values, 95):.2f} ms "
            f"p99={pct(values, 99):.2f} ms max={max(values, default=0):.1f} ms")


def slope_mib_per_hour(samples):
    """Least-squares slope of (seconds, MiB) samples."""
    if len(samples) < 3:
        return 0.0
    xs = [s[0] for s in samples]
    ys = [s[1] for s in samples]
    mx, my = statistics.fmean(xs), statistics.fmean(ys)
    den = sum((x - mx) ** 2 for x in xs)
    return 0.0 if den == 0 else sum((x - mx) * (y - my) for x, y in zip(xs, ys)) / den * 3600


def totp(secret, at=None, step_offset=0):
    counter = int((at or time.time()) // 30) + step_offset
    digest = hmac.new(secret, struct.pack(">Q", counter), hashlib.sha1).digest()
    offset = digest[-1] & 0x0F
    code = (struct.unpack(">I", digest[offset:offset + 4])[0] & 0x7FFFFFFF) % 1_000_000
    return f"{code:06d}"


def b32decode(text):
    text = text.upper().replace(" ", "")
    return base64.b32decode(text + "=" * (-len(text) % 8))


class Client:
    """One keep-alive connection; reconnects after errors."""

    def __init__(self, cookie=None, timeout=30):
        self.cookie, self.timeout, self.conn = cookie, timeout, None
        self.last_ms = 0.0

    def request(self, method, path, body=None, headers=None):
        hdrs = {"Origin": ORIGIN}
        if self.cookie:
            hdrs["Cookie"] = self.cookie
        if body is not None:
            hdrs["Content-Type"] = "application/json"
            body = json.dumps(body)
        hdrs.update(headers or {})
        for attempt in (0, 1):
            if self.conn is None:
                self.conn = http.client.HTTPConnection(HOST, PORT, timeout=self.timeout)
            start = time.perf_counter()
            try:
                self.conn.request(method, path, body=body, headers=hdrs)
                response = self.conn.getresponse()
                raw = response.read()
            except (OSError, http.client.HTTPException):
                self.conn.close()
                self.conn = None
                if attempt:
                    self.last_ms = (time.perf_counter() - start) * 1000
                    return 0, None, self.last_ms, None
                continue
            ms = self.last_ms = (time.perf_counter() - start) * 1000
            try:
                data = json.loads(raw) if raw else None
            except ValueError:
                data = None
            return response.status, data, ms, response
        return 0, None, 0.0, None

    def close(self):
        if self.conn:
            self.conn.close()


def sign_in_with_new_mfa(email, password):
    client = Client()
    status, body, _, response = client.request("POST", "/api/auth/login",
                                               {"email": email, "password": password})
    if status != 200:
        raise SystemExit(f"login {email} -> {status} {body}")
    client.cookie = response.getheader("Set-Cookie").split(";")[0]
    status, body, _, _ = client.request("POST", "/api/auth/mfa/setup", {})
    if status != 200:
        raise SystemExit(f"mfa setup {email} -> {status} {body}")
    secret = b32decode(body["secret"])
    status, body, _, _ = client.request("POST", "/api/auth/mfa/enable", {"code": totp(secret)})
    if status != 200:
        raise SystemExit(f"mfa enable {email} -> {status} {body}")
    return client, secret


class Sampler(threading.Thread):
    """Samples API memory, CPU, threads and DB connections."""

    def __init__(self, pid, every):
        super().__init__(daemon=True)
        self.pid, self.every = pid, every
        self.samples, self.running = [], True
        self.t0 = time.monotonic()

    def run(self):
        while self.running:
            self.samples.append({
                "t": time.monotonic() - self.t0,
                "rss": rss_mib(self.pid),
                "cpu": cpu_seconds(self.pid),
                "threads": threads_of(self.pid),
                "db": db_connections(),
            })
            time.sleep(self.every)

    def stop(self):
        self.running = False
        self.join()


# ----------------------------------------------------------------- phases
def setup(args):
    print("== setup", flush=True)
    admin, _ = sign_in_with_new_mfa(args.email, args.password)
    tenants = []
    for i in range(args.tenants):
        slug = f"soak-{uuid.uuid4().hex[:8]}"
        owner = f"owner-{slug}@soak.test"
        status, body, _, _ = admin.request("POST", "/api/platform/tenant-invitations", {
            "slug": slug, "display_name": f"Soak ISP {i}", "owner_email": owner,
            "owner_name": "Soak Owner",
        })
        if status != 201:
            raise SystemExit(f"create tenant -> {status} {body}")
        registration = Client()
        status, registered, _, _ = registration.request(
            "POST", "/api/invitations/register", {"token": body["token"], "password": PASSWORD})
        registration.close()
        if status != 201:
            raise SystemExit(f"register owner -> {status} {registered}")
        client, _ = sign_in_with_new_mfa(owner, PASSWORD)
        accounts = {}
        for code, kind in (("1000", "asset"), ("4000", "income")):
            status, body, _, _ = client.request("POST", "/api/accounts",
                                                {"code": code, "name": code, "kind": kind})
            if status != 201:
                raise SystemExit(f"create account -> {status} {body}")
            accounts[kind] = body["id"]
        tenants.append({"slug": slug, "cookie": client.cookie, "accounts": accounts})
        client.close()
    admin.close()
    print(f"created {len(tenants)} ISPs with MFA owners", flush=True)
    return tenants


def entry(tenant, key, amount=1500):
    return {"idempotency_key": key, "memo": "soak", "lines": [
        {"account_id": tenant["accounts"]["asset"], "debit_minor": amount},
        {"account_id": tenant["accounts"]["income"], "credit_minor": amount},
    ]}


def steady(args, pid, tenants):
    seconds = args.minutes * 60
    print(f"== steady: {args.workers} workers, {len(tenants)} ISPs, {args.minutes} min", flush=True)
    stop = time.monotonic() + seconds
    lat = {k: [] for k in ("me", "accounts", "entries", "post", "repost", "reverse")}
    statuses, lock = {}, threading.Lock()
    posted = [[] for _ in tenants]

    def worker(n):
        rnd = random.Random(n)
        tenant_index = n % len(tenants)
        tenant = tenants[tenant_index]
        client = Client(tenant["cookie"])
        local = {k: [] for k in lat}
        local_status = {}
        while time.monotonic() < stop:
            roll = rnd.random()
            if roll < 0.45:
                op, status, *_ = ("me", *client.request("GET", "/api/auth/me"))
            elif roll < 0.60:
                op, status, *_ = ("accounts", *client.request("GET", "/api/accounts"))
            elif roll < 0.75:
                op, status, *_ = ("entries", *client.request("GET", "/api/journal/entries?limit=50"))
            elif roll < 0.92 or not posted[tenant_index]:
                key = f"soak:{uuid.uuid4().hex}"
                result = client.request("POST", "/api/journal/entries", entry(tenant, key))
                op, status = "post", result[0]
                if status == 201:
                    posted[tenant_index].append((key, result[1]["entry_id"]))
            elif roll < 0.98:
                key, _ = rnd.choice(posted[tenant_index])
                op, status, *_ = ("repost", *client.request("POST", "/api/journal/entries",
                                                            entry(tenant, key)))
            else:
                _, entry_id = rnd.choice(posted[tenant_index])
                op, status, *_ = ("reverse", *client.request(
                    "POST", f"/api/journal/entries/{entry_id}/reverse", {"memo": "soak"}))
            local[op].append(client.last_ms)
            local_status[(op, status)] = local_status.get((op, status), 0) + 1
        client.close()
        with lock:
            for k, v in local.items():
                lat[k].extend(v)
            for k, v in local_status.items():
                statuses[k] = statuses.get(k, 0) + v

    sampler = Sampler(pid, args.sample_seconds)
    sampler.start()
    cpu0, t0 = cpu_seconds(pid), time.monotonic()
    pool = [threading.Thread(target=worker, args=(n,)) for n in range(args.workers)]
    for t in pool:
        t.start()
    for t in pool:
        t.join()
    elapsed, cpu = time.monotonic() - t0, cpu_seconds(pid) - cpu0
    sampler.stop()

    total = sum(statuses.values())
    ok = sum(v for (op, s), v in statuses.items()
             if (op in ("me", "accounts", "entries") and s == 200)
             or (op == "post" and s == 201) or (op == "repost" and s == 200)
             or (op == "reverse" and s in (200, 201, 400, 409)))
    for op, values in lat.items():
        if values:
            print(f"  {op:<9} {latency_line(values)}")
    print(f"  {total} requests in {elapsed:.0f} s = {total / elapsed:.0f} req/s; "
          f"{cpu * 1000 / max(total, 1):.3f} ms API CPU per request; statuses {sorted(statuses.items())}")

    samples = sampler.samples
    rss = [(s["t"], s["rss"]) for s in samples]
    second_half = rss[len(rss) // 2:]
    growth = second_half[-1][1] - second_half[0][1] if second_half else 0
    slope = slope_mib_per_hour(second_half)
    peak_db = max((s["db"] for s in samples if s["db"] is not None), default=None)
    print(f"  RSS start {rss[0][1]:.1f} MiB, end {rss[-1][1]:.1f} MiB, peak {max(r for _, r in rss):.1f} MiB; "
          f"second-half growth {growth:+.1f} MiB, slope {slope:+.1f} MiB/h; "
          f"threads max {max(s['threads'] for s in samples)}; DB connections max {peak_db}")

    all_lat = [x for v in lat.values() for x in v]
    check("steady: all requests succeeded", ok == total, f"{total - ok} unexpected of {total}")
    check("steady: p99 latency under 250 ms", pct(all_lat, 99) < 250, f"p99={pct(all_lat, 99):.1f} ms")
    # Growth over the second half should be noise, not a trend. Short runs
    # are noisy, so the slope limit only applies to runs of 10+ minutes.
    check("steady: no continuing memory growth",
          growth < 8 and (args.minutes < 10 or slope < 4),
          f"second half {growth:+.1f} MiB, {slope:+.1f} MiB/h")
    summary["phases"]["steady"] = {
        "seconds": elapsed, "requests": total, "req_per_s": total / elapsed,
        "cpu_ms_per_request": cpu * 1000 / max(total, 1),
        "latency_ms": {k: {"p50": pct(v, 50), "p95": pct(v, 95), "p99": pct(v, 99)}
                       for k, v in lat.items() if v},
        "rss_mib": {"start": rss[0][1], "end": rss[-1][1], "peak": max(r for _, r in rss),
                    "second_half_growth": growth, "slope_per_hour": slope},
        "max_db_connections": peak_db, "samples": samples,
    }
    return rss[-1][1], posted


def flood(args, pid, tenants, steady_rss):
    print(f"== flood: {args.flood_threads} threads of bad sign-ins for {args.flood_seconds} s", flush=True)
    sources = [f"198.18.{i // 250}.{i % 250 + 1}" for i in range(200)]
    stop = time.monotonic() + args.flood_seconds
    counts, lock = {}, threading.Lock()
    probe_lat, peak = [], [rss_mib(pid)]

    def attacker(n):
        client = Client(timeout=30)
        local = {}
        while time.monotonic() < stop:
            status, *_ = client.request(
                "POST", "/api/auth/login",
                {"email": f"nobody-{n}@soak.test", "password": "wrong password"},
                {"X-Forwarded-For": sources[random.randrange(len(sources))]})
            local[status] = local.get(status, 0) + 1
        client.close()
        with lock:
            for k, v in local.items():
                counts[k] = counts.get(k, 0) + v

    def probe():
        client = Client(tenants[0]["cookie"])
        while time.monotonic() < stop:
            status, _, ms, _ = client.request("GET", "/api/auth/me")
            if status == 200:
                probe_lat.append(ms)
            peak.append(rss_mib(pid))
            time.sleep(0.05)
        client.close()

    cpu0, t0 = cpu_seconds(pid), time.monotonic()
    pool = [threading.Thread(target=attacker, args=(n,)) for n in range(args.flood_threads)]
    pool.append(threading.Thread(target=probe))
    for t in pool:
        t.start()
    for t in pool:
        t.join()
    elapsed, cpu = time.monotonic() - t0, cpu_seconds(pid) - cpu0
    hashed = counts.get(401, 0)
    print(f"  statuses {sorted(counts.items())}; {hashed / elapsed:.0f} hashes/s; "
          f"API CPU {cpu / elapsed:.2f} cores; peak RSS {max(peak):.1f} MiB; "
          f"signed-in probe {latency_line(probe_lat)}")
    cores = os.cpu_count() or 1
    bound = steady_rss + args.hash_concurrency * ARGON2_MIB + 32
    check("flood: only 401 or 429 returned", set(counts) <= {401, 429}, str(sorted(counts)))
    check("flood: excess sign-ins refused", counts.get(429, 0) > 0, f"{counts.get(429, 0)} refused")
    check("flood: memory bounded by hasher pool", max(peak) < bound,
          f"peak {max(peak):.1f} MiB < {bound:.0f} MiB")
    check("flood: CPU bounded", cpu / elapsed <= min(cores, args.hash_concurrency + 1.5),
          f"{cpu / elapsed:.2f} cores (hash workers {args.hash_concurrency}, host {cores})")
    check("flood: signed-in requests still served", len(probe_lat) > 0 and pct(probe_lat, 95) < 500,
          f"p95={pct(probe_lat, 95):.1f} ms")
    summary["phases"]["flood"] = {"statuses": counts, "seconds": elapsed, "cpu_cores": cpu / elapsed,
                                  "peak_rss_mib": max(peak), "probe_p95_ms": pct(probe_lat, 95)}


def wait_for_new_rate_window():
    # The flood used up this minute's global sign-in budget (fixed window).
    print("  waiting 61 s for the sign-in rate window to reset", flush=True)
    time.sleep(61)


def cancelled(args, pid):
    print(f"== cancel: {args.cancel_requests} sign-ins abandoned mid-request", flush=True)
    wait_for_new_rate_window()
    body = json.dumps({"email": "nobody@soak.test", "password": "wrong password"}).encode()
    request = (
        f"POST /api/auth/login HTTP/1.1\r\nHost: {HOST}\r\nOrigin: {ORIGIN}\r\n"
        f"Content-Type: application/json\r\nContent-Length: {len(body)}\r\n"
        f"X-Forwarded-For: 198.19.0.%d\r\n\r\n"
    )
    rss0 = rss_mib(pid)

    def abandon(i):
        with socket.create_connection((HOST, PORT), timeout=5) as sock:
            sock.sendall((request % (i % 200 + 1)).encode() + body)
            time.sleep(0.002)
        # closing without reading: the server sees the client gone

    pool = [threading.Thread(target=abandon, args=(i,)) for i in range(args.cancel_requests)]
    for t in pool:
        t.start()
    for t in pool:
        t.join()
    # Give abandoned hashes time to finish, then a real sign-in must work.
    time.sleep(3)
    client = Client()
    status, _, ms, _ = client.request(
        "POST", "/api/auth/login", {"email": "nobody@soak.test", "password": "x"},
        {"X-Forwarded-For": "198.19.1.1"})
    client.close()
    rss1 = rss_mib(pid)
    print(f"  follow-up sign-in {status} in {ms:.0f} ms; RSS {rss0:.1f} -> {rss1:.1f} MiB; "
          f"threads {threads_of(pid)}")
    check("cancel: hasher recovers after abandoned sign-ins", status == 401 and ms < 2000,
          f"status {status}, {ms:.0f} ms")
    summary["phases"]["cancel"] = {"follow_up_status": status, "follow_up_ms": ms,
                                   "rss_before": rss0, "rss_after": rss1}


def pool_exhaustion(args, pid, tenants):
    print(f"== pool: {args.pool_threads} concurrent DB requests for {args.pool_seconds} s", flush=True)
    stop = time.monotonic() + args.pool_seconds
    counts, lat, lock = {}, [], threading.Lock()

    def worker(n):
        client = Client(tenants[n % len(tenants)]["cookie"], timeout=15)
        local, local_lat = {}, []
        while time.monotonic() < stop:
            status, _, ms, _ = client.request("GET", "/api/journal/entries?limit=200")
            local[status] = local.get(status, 0) + 1
            local_lat.append(ms)
        client.close()
        with lock:
            lat.extend(local_lat)
            for k, v in local.items():
                counts[k] = counts.get(k, 0) + v

    peak_db = [0]

    def watch():
        while time.monotonic() < stop:
            peak_db[0] = max(peak_db[0], db_connections() or 0)
            time.sleep(0.5)

    pool = [threading.Thread(target=worker, args=(n,)) for n in range(args.pool_threads)]
    pool.append(threading.Thread(target=watch))
    for t in pool:
        t.start()
    for t in pool:
        t.join()
    start = time.perf_counter()
    status, *_ = Client().request("GET", "/health/ready")
    ready_ms = (time.perf_counter() - start) * 1000
    print(f"  statuses {sorted(counts.items())}; {latency_line(lat)}; "
          f"DB connections peak {peak_db[0]}; ready afterwards {status} in {ready_ms:.0f} ms")
    check("pool: only 200 or 503 returned", set(counts) <= {200, 503}, str(sorted(counts)))
    check("pool: no request waits beyond the acquire timeout", max(lat, default=0) < 5000,
          f"max {max(lat, default=0):.0f} ms")
    check("pool: connections stay within the pool size",
          peak_db[0] <= args.db_max_connections + 2, f"peak {peak_db[0]} (pool {args.db_max_connections})")
    check("pool: ready immediately afterwards", status == 200 and ready_ms < 1000, f"{ready_ms:.0f} ms")
    summary["phases"]["pool"] = {"statuses": counts, "p99_ms": pct(lat, 99),
                                 "max_ms": max(lat, default=0), "peak_db": peak_db[0]}


def finance(args, tenants):
    print("== finance: concurrent duplicates and reversals", flush=True)
    tenant = tenants[-1]
    n = args.race_threads
    barrier = threading.Barrier(n)

    def race(fn):
        results = [None] * n

        def run(i):
            client = Client(tenant["cookie"])
            client.request("GET", "/api/auth/me")  # connect before the barrier
            barrier.wait()
            results[i] = fn(client)
            client.close()

        pool = [threading.Thread(target=run, args=(i,)) for i in range(n)]
        for t in pool:
            t.start()
        for t in pool:
            t.join()
        return results

    for round_ in range(args.race_rounds):
        key = f"race:{uuid.uuid4().hex}"
        posts = race(lambda c: c.request("POST", "/api/journal/entries", entry(tenant, key, 777))[:2])
        created = [b["entry_id"] for s, b in posts if s == 201]
        replayed = [b["entry_id"] for s, b in posts if s == 200]
        ids = set(created + replayed)
        ok = len(created) == 1 and len(replayed) == n - 1 and len(ids) == 1
        if round_ == 0 or not ok:
            check(f"finance: duplicate posting round {round_ + 1} creates one entry", ok,
                  f"201x{len(created)} 200x{len(replayed)} other={[s for s, _ in posts if s not in (200, 201)]}")
        if not ok:
            return
        entry_id = created[0]
        reversals = race(lambda c: c.request(
            "POST", f"/api/journal/entries/{entry_id}/reverse", {"memo": f"race {uuid.uuid4().hex[:4]}"})[:2])
        made = [b["entry_id"] for s, b in reversals if s == 201]
        same = [b["entry_id"] for s, b in reversals if s == 200]
        ok = len(made) == 1 and len(same) == n - 1 and len(set(made + same)) == 1
        if round_ == 0 or not ok:
            check(f"finance: concurrent reversal round {round_ + 1} reverses once", ok,
                  f"201x{len(made)} 200x{len(same)} other={[s for s, _ in reversals if s not in (200, 201)]}")
        if not ok:
            return
    check(f"finance: {args.race_rounds} race rounds consistent", True)


def recovery(args, pid, steady_rss):
    print(f"== recovery: idle {args.recovery_seconds} s", flush=True)
    cpu0 = cpu_seconds(pid)
    time.sleep(args.recovery_seconds)
    idle_cpu = (cpu_seconds(pid) - cpu0) / args.recovery_seconds
    rss = rss_mib(pid)
    db = db_connections()
    print(f"  RSS {rss:.1f} MiB (end of steady {steady_rss:.1f}); idle CPU {idle_cpu * 100:.2f}%; "
          f"threads {threads_of(pid)}; DB connections {db}")
    # The allocator may keep one freed Argon2 buffer per hashing thread, so
    # memory after abuse is bounded by the hasher pool, not back to steady.
    limit = steady_rss + args.hash_concurrency * ARGON2_MIB + 32
    check("recovery: memory returns within the hasher bound of steady state", rss < limit,
          f"{rss:.1f} MiB < {limit:.0f} MiB")
    check("recovery: idle CPU under 2%", idle_cpu < 0.02, f"{idle_cpu * 100:.2f}%")
    summary["phases"]["recovery"] = {"rss_mib": rss, "idle_cpu": idle_cpu, "db_connections": db}


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--pid", type=int, required=True)
    p.add_argument("--email", required=True, help="platform admin without MFA yet")
    p.add_argument("--password", required=True)
    p.add_argument("--minutes", type=float, default=30)
    p.add_argument("--tenants", type=int, default=4)
    p.add_argument("--workers", type=int, default=8)
    p.add_argument("--sample-seconds", type=float, default=5)
    p.add_argument("--flood-threads", type=int, default=48)
    p.add_argument("--flood-seconds", type=int, default=30)
    p.add_argument("--cancel-requests", type=int, default=200)
    p.add_argument("--pool-threads", type=int, default=64)
    p.add_argument("--pool-seconds", type=int, default=20)
    p.add_argument("--race-threads", type=int, default=16)
    p.add_argument("--race-rounds", type=int, default=20)
    p.add_argument("--recovery-seconds", type=int, default=30)
    p.add_argument("--hash-concurrency", type=int,
                   default=int(os.environ.get("PASSWORD_HASH_CONCURRENCY", "4")))
    p.add_argument("--db-max-connections", type=int,
                   default=int(os.environ.get("DB_MAX_CONNECTIONS", "16")))
    p.add_argument("--json", help="write the summary here")
    args = p.parse_args()

    print(f"API pid {args.pid}: idle RSS {rss_mib(args.pid):.1f} MiB, {threads_of(args.pid)} threads, "
          f"host {os.cpu_count()} CPUs", flush=True)
    tenants = setup(args)
    steady_rss, _ = steady(args, args.pid, tenants)
    flood(args, args.pid, tenants, steady_rss)
    cancelled(args, args.pid)
    pool_exhaustion(args, args.pid, tenants)
    finance(args, tenants)
    recovery(args, args.pid, steady_rss)

    if args.json:
        with open(args.json, "w") as f:
            json.dump(summary, f, indent=1)
    print(f"\n{len(summary['checks']) - len(failures)} passed, {len(failures)} failed")
    raise SystemExit(1 if failures else 0)


if __name__ == "__main__":
    main()
