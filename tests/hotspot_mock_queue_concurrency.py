"""Disposable schema-32 -> 33 upgrade and actual cross-tenant staging races."""
import os
import subprocess
import time

if (
    os.environ.get("CI") != "true"
    or os.environ.get("PGDATABASE") != "hotspot_cap_ci"
    or os.environ.get("PGHOST") != "localhost"
):
    raise SystemExit("requires disposable local hotspot_cap_ci database")

CMD = ["psql", "-XqAt", "-v", "ON_ERROR_STOP=1", "-v", "VERBOSITY=verbose"]
MIGRATION = "migrations/0033_hotspot_mock_queue_capacity.sql"


def sql(query):
    return subprocess.check_output(CMD + ["-c", query], text=True, timeout=20).strip()


def tenant(n):
    return f"md5('cap-race-tenant-{n}')::uuid"


def pass_id(n):
    return f"md5('cap-race-pass-{n}-1')::uuid"


def scoped(n, statement, end="COMMIT"):
    tid = sql(f"SELECT {tenant(n)}")
    return (
        f"BEGIN; SET LOCAL ROLE isp_migrator; SET LOCAL app.tenant_id='{tid}'; "
        "SET LOCAL app.system_worker='on'; SET LOCAL lock_timeout='8s'; "
        f"{statement}; {end};"
    )


def stage(n):
    return f"SELECT isp.hotspot_mock_stage({pass_id(n)},decode(repeat('11',32),'hex'),1)"


def count_is(expected):
    result = sql(
        "SELECT queued_count || ':' || "
        "(SELECT count(*) FROM isp.hotspot_access_mock_jobs WHERE state='queued') "
        "FROM isp.hotspot_mock_queue_capacity"
    )
    assert result == f"{expected}:{expected}", result


def no_partial(n):
    result = sql(
        f"SELECT (SELECT count(*) FROM isp.hotspot_access_intents WHERE tenant_id={tenant(n)})"
        f" || ':' || (SELECT count(*) FROM isp.hotspot_access_device_bindings WHERE tenant_id={tenant(n)})"
        f" || ':' || (SELECT count(*) FROM isp.hotspot_access_mock_jobs WHERE tenant_id={tenant(n)})"
        f" || ':' || (SELECT count(*) FROM isp.audit_log WHERE tenant_id={tenant(n)} AND action='hotspot.mock_stage')"
    )
    assert result == "0:0:0:0", result


def migrate():
    return subprocess.run(
        CMD + ["-1", "-c", "SET ROLE isp_migrator", "-f", MIGRATION],
        text=True, capture_output=True, timeout=30,
    )


assert sql("SELECT max(version) FROM isp.schema_version") == "32"

# Metadata-only historical rows deliberately exercise the upgrade counter;
# contenders 12, 13 and 14 instead use committed, balanced paid orders.
sql("""
BEGIN;
INSERT INTO isp.users(id,email,display_name,password_hash)
VALUES(md5('cap-race-user')::uuid,'cap-race@example.test','Mock','$argon2id$fixture');
INSERT INTO isp.tenants(id,slug,display_name)
SELECT md5('cap-race-tenant-'||n)::uuid,'cap-race-'||n,'Mock race '||n
FROM generate_series(1,14) n;
INSERT INTO isp.service_plans(tenant_id,id,name,kind,price_minor,duration_minutes,
    down_kbps,up_kbps,created_by)
SELECT md5('cap-race-tenant-'||n)::uuid,md5('cap-race-plan-'||n)::uuid,'Mock plan',
    'hotspot',100,60,1000,1000,md5('cap-race-user')::uuid
FROM generate_series(1,14) n;
INSERT INTO isp.hotspot_orders(tenant_id,id,plan_id,plan_name,duration_minutes,
    net_minor,tax_minor,gross_minor,phone,idempotency_key)
SELECT md5('cap-race-tenant-'||n)::uuid,md5('cap-race-order-'||n||'-'||j)::uuid,
    md5('cap-race-plan-'||n)::uuid,'Mock plan',60,90,10,100,'+254700000001',
    'cap-race-'||n||'-'||j
FROM generate_series(1,14) n CROSS JOIN generate_series(1,100) j
WHERE n<=10 OR j=1;
DO $fixture$
DECLARE n integer; t uuid; o uuid; e uuid;
BEGIN
    FOR n IN 12..14 LOOP
        t := md5('cap-race-tenant-'||n)::uuid;
        o := md5('cap-race-order-'||n||'-1')::uuid;
        INSERT INTO isp.journal_entries(tenant_id,idempotency_key)
        VALUES(t,'hotspot:'||o::text) RETURNING id INTO e;
        INSERT INTO isp.journal_lines(tenant_id,entry_id,line_no,account_id,debit_minor,credit_minor)
        SELECT t,e,l.n,a.id,l.d,l.c
        FROM (VALUES (1,'1020',100,0),(2,'4100',0,90),(3,'2200',0,10)) l(n,code,d,c)
        JOIN isp.accounts a ON a.tenant_id=t AND a.code=l.code;
        UPDATE isp.hotspot_orders SET status='paid',paid_at=now(),payment_ref='MOCK'
        WHERE tenant_id=t AND id=o;
    END LOOP;
END $fixture$;
INSERT INTO isp.hotspot_passes(tenant_id,id,order_id,phone,duration_minutes,created_at)
SELECT o.tenant_id,md5('cap-race-pass-'||n||'-'||j)::uuid,o.id,o.phone,
    o.duration_minutes,coalesce(o.paid_at,o.created_at)
FROM generate_series(1,14) n CROSS JOIN generate_series(1,100) j
CROSS JOIN isp.hotspot_orders o WHERE o.id=md5('cap-race-order-'||n||'-'||j)::uuid;
INSERT INTO isp.hotspot_access_intents(tenant_id,pass_id,order_id,duration_minutes,entitlement_at,redeem_by)
SELECT p.tenant_id,p.id,p.order_id,p.duration_minutes,p.created_at,p.created_at+interval '24 hours'
FROM isp.hotspot_passes p
WHERE p.tenant_id IN (
    SELECT md5('cap-race-tenant-'||n)::uuid FROM generate_series(1,11) n
);
INSERT INTO isp.hotspot_access_mock_jobs(tenant_id,pass_id)
SELECT tenant_id,pass_id FROM isp.hotspot_access_intents;
COMMIT;
""")
assert sql("SELECT count(*) FROM isp.hotspot_access_mock_jobs WHERE state='queued'") == "1001"

# A queue above the new cap must abort the entire migration, not lose rows.
failed = migrate()
assert failed.returncode != 0 and "23514" in failed.stderr, failed.stderr
assert sql("SELECT max(version) FROM isp.schema_version") == "32"
assert sql("SELECT to_regclass('isp.hotspot_mock_queue_capacity') IS NULL") == "t"
assert sql("SELECT count(*) FROM isp.hotspot_access_mock_jobs WHERE state='queued'") == "1001"
assert sql(scoped(1, "SELECT isp.hotspot_mock_tick(2)")) == "2"
applied = migrate()
assert applied.returncode == 0, applied.stderr
assert sql("SELECT max(version) FROM isp.schema_version") == "33"
count_is(999)
assert sql("SELECT count(*) FROM isp.hotspot_access_mock_jobs WHERE state='blocked_fencing'") == "2"
assert sql(
    "SELECT NOT EXISTS(SELECT 1 FROM pg_policies WHERE schemaname='isp' "
    "AND policyname='hotspot_mock_capacity_backfill')"
) == "t"
print("PASS: schema 33 refuses over-cap upgrade and backfills existing queued rows")


def spawn(name, query):
    return subprocess.Popen(
        CMD + ["-c", query], env={**os.environ, "PGAPPNAME": name},
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
    )


def wait_for(child, predicate):
    deadline = time.monotonic() + 3
    while time.monotonic() < deadline:
        if child.poll() is not None:
            raise AssertionError(child.communicate())
        if sql(f"SELECT EXISTS({predicate})") == "t":
            return
        time.sleep(0.025)
    raise AssertionError("race synchronization point not observed")


def finish(child):
    out, err = child.communicate(timeout=15)
    assert child.returncode == 0, (out, err)
    return out.splitlines()[0]


def race(first, second, commit, expected_second):
    holder = spawn(
        "cap_race_holder",
        scoped(first, stage(first) + "; SELECT pg_sleep(4)", "COMMIT" if commit else "ROLLBACK"),
    )
    contender = None
    try:
        wait_for(holder, "SELECT 1 FROM pg_stat_activity WHERE application_name='cap_race_holder' AND wait_event='PgSleep'")
        contender = spawn("cap_race_contender", scoped(second, stage(second)))
        # Require the actual blocking PID relationship, not only an elapsed
        # sleep or generic lock wait. The two stage calls use distinct tenants.
        wait_for(contender, """
            SELECT 1 FROM pg_stat_activity c JOIN pg_stat_activity h
            ON h.pid=ANY(pg_blocking_pids(c.pid))
            WHERE c.application_name='cap_race_contender'
              AND h.application_name='cap_race_holder' AND c.wait_event_type='Lock'
        """)
        assert finish(holder) == "queued"
        assert finish(contender) == expected_second
    finally:
        for child in (holder, contender):
            if child is not None and child.poll() is None:
                child.kill()
                child.communicate()


# Only one of two tenants can commit the final slot.
race(12, 13, True, "full")
count_is(1000)
no_partial(13)
assert sql(scoped(12, stage(12))) == "queued"  # replay at full
count_is(1000)

# A rolled-back admission must release the final slot for its waiter.
assert sql(scoped(1, "SELECT isp.hotspot_mock_tick(1)")) == "1"
count_is(999)
race(13, 14, False, "queued")
no_partial(13)
count_is(1000)
assert sql(scoped(13, stage(13))) == "full"
no_partial(13)

# Independently release and reuse a slot through the real stage API.
assert sql(scoped(12, "SELECT isp.hotspot_mock_tick(1)")) == "1"
count_is(999)
assert sql(scoped(13, stage(13))) == "queued"
count_is(1000)
assert sql(scoped(12, stage(12))) == "blocked_fencing"
count_is(1000)
print("PASS: cross-tenant final slot commit/rollback, replay and reuse")
