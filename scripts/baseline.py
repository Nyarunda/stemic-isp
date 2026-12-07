#!/usr/bin/env python3
"""Baseline API measurements (standard library only).

Measures latency percentiles, throughput, process memory (RSS) and process
CPU time per request for a running isp-api, on the machine it runs on.
These are baselines for regression tracking, not capacity claims.

  python3 scripts/baseline.py --pid <api pid> --email E --password P
"""
import argparse
import http.client
import json
import os
import statistics
import threading
import time

HOST, PORT = "127.0.0.1", 8080
ORIGIN = os.environ.get("APP_ORIGIN", "http://127.0.0.1:5173")
CLK_TCK = os.sysconf("SC_CLK_TCK")


def rss_kib(pid):
    with open(f"/proc/{pid}/status") as f:
        for line in f:
            if line.startswith("VmRSS:"):
                return int(line.split()[1])
    return -1


def cpu_seconds(pid):
    with open(f"/proc/{pid}/stat") as f:
        fields = f.read().rsplit(")", 1)[1].split()
    return (int(fields[11]) + int(fields[12])) / CLK_TCK  # utime + stime


def percentile(values, p):
    values = sorted(values)
    k = max(0, min(len(values) - 1, round(p / 100 * (len(values) - 1))))
    return values[k]


def run(method, path, count, headers=None, body=None):
    conn = http.client.HTTPConnection(HOST, PORT, timeout=10)
    latencies = []
    for _ in range(count):
        start = time.perf_counter()
        conn.request(method, path, body=body, headers=headers or {})
        response = conn.getresponse()
        response.read()
        latencies.append((time.perf_counter() - start) * 1000)
        if response.status >= 400:
            raise SystemExit(f"{method} {path} -> {response.status}")
    conn.close()
    return latencies


def report(name, latencies, seconds=None, cpu=None):
    line = (
        f"{name:<34} n={len(latencies):<5} p50={statistics.median(latencies):7.2f} ms "
        f"p95={percentile(latencies, 95):7.2f} ms p99={percentile(latencies, 99):7.2f} ms"
    )
    if seconds:
        line += f"  {len(latencies) / seconds:8.0f} req/s"
    if cpu is not None:
        line += f"  {cpu * 1000 / len(latencies):6.3f} ms CPU/req"
    print(line)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--pid", type=int, required=True)
    parser.add_argument("--email", required=True)
    parser.add_argument("--password", required=True)
    args = parser.parse_args()

    print(f"idle RSS: {rss_kib(args.pid) / 1024:.1f} MiB")

    run("GET", "/health/live", 200)  # warm-up
    cpu0, t0 = cpu_seconds(args.pid), time.perf_counter()
    live = run("GET", "/health/live", 2000)
    report("GET /health/live (no DB)", live, time.perf_counter() - t0, cpu_seconds(args.pid) - cpu0)

    cpu0, t0 = cpu_seconds(args.pid), time.perf_counter()
    ready = run("GET", "/health/ready", 1000)
    report("GET /health/ready (1 query)", ready, time.perf_counter() - t0, cpu_seconds(args.pid) - cpu0)

    login_body = json.dumps({"email": args.email, "password": args.password})
    login_headers = {"Content-Type": "application/json", "Origin": ORIGIN}
    conn = http.client.HTTPConnection(HOST, PORT, timeout=30)
    logins = []
    cookie = None
    for _ in range(10):
        start = time.perf_counter()
        conn.request("POST", "/api/auth/login", body=login_body, headers=login_headers)
        response = conn.getresponse()
        response.read()
        logins.append((time.perf_counter() - start) * 1000)
        cookie = response.getheader("Set-Cookie").split(";")[0]
    conn.close()
    report("POST /api/auth/login (Argon2id)", logins)

    me_headers = {"Cookie": cookie}
    run("GET", "/api/auth/me", 100, me_headers)  # warm-up
    cpu0, t0 = cpu_seconds(args.pid), time.perf_counter()
    me = run("GET", "/api/auth/me", 1000, me_headers)
    report("GET /api/auth/me (session + RLS)", me, time.perf_counter() - t0, cpu_seconds(args.pid) - cpu0)

    threads, per_thread = 8, 250
    results = [[] for _ in range(threads)]

    def worker(i):
        results[i] = run("GET", "/api/auth/me", per_thread, me_headers)

    cpu0, t0 = cpu_seconds(args.pid), time.perf_counter()
    pool = [threading.Thread(target=worker, args=(i,)) for i in range(threads)]
    for t in pool:
        t.start()
    for t in pool:
        t.join()
    elapsed = time.perf_counter() - t0
    combined = [x for r in results for x in r]
    report(f"GET /api/auth/me x{threads} concurrent", combined, elapsed, cpu_seconds(args.pid) - cpu0)

    print(f"RSS after load: {rss_kib(args.pid) / 1024:.1f} MiB")


if __name__ == "__main__":
    main()
