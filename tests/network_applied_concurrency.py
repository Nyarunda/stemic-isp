"""CI-only concurrency checks against the isolated network_applied_ci DB."""
import os
import subprocess
import time

if os.environ.get("PGDATABASE") != "network_applied_ci" or os.environ.get("CI") != "true":
    raise SystemExit("requires disposable CI database")

TENANT = "00000000-0000-0000-0000-000000000101"
ROUTER = "00000000-0000-0000-0000-000000000301"
PEER = "00000000-0000-0000-0000-000000000401"
READY = f"isp.wireguard_router_path_ready('{TENANT}','{ROUTER}')"
REV = "(SELECT revision FROM isp.wireguard_desired_revision)"
PAYLOAD = """(SELECT jsonb_agg(jsonb_build_object('public_key',encode(public_key,'base64'),
'allowed_ips',jsonb_build_array(tunnel_ip::text))) FROM isp.wireguard_peers WHERE revoked_at IS NULL)"""

def sql(query):
    return subprocess.check_output(
        ["psql", "-XqAt", "-v", "ON_ERROR_STOP=1", "-c", query],
        text=True, timeout=15,
    ).strip()

def holding(name, query):
    env = {**os.environ, "PGAPPNAME": name}
    child = subprocess.Popen(
        ["psql", "-XqAt", "-v", "ON_ERROR_STOP=1", "-c", query],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=env,
    )
    deadline = time.monotonic() + 10
    try:
        while time.monotonic() < deadline:
            if child.poll() is not None:
                raise AssertionError(child.communicate())
            if sql(f"SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE application_name='{name}' AND wait_event='PgSleep')") == "t":
                return child
            time.sleep(0.05)
        raise AssertionError("holder did not reach synchronization sleep")
    except BaseException:
        child.kill()
        child.communicate()
        raise

def done(child):
    out, err = child.communicate(timeout=15)
    if child.returncode:
        raise AssertionError(err)
    return out.strip()

# Metadata edits must not take allocator; lifecycle updates must contend.
child = holding("applied_allocator_hold", "BEGIN; SELECT 1 FROM isp.wireguard_allocator FOR UPDATE; SELECT pg_sleep(5); COMMIT")
try:
    sql(f"SET lock_timeout='500ms'; UPDATE isp.routers SET site='new site' WHERE id='{ROUTER}'; UPDATE isp.tenants SET display_name='new name' WHERE id='{TENANT}'")
    result = subprocess.run(
        ["psql", "-XqAt", "-v", "ON_ERROR_STOP=1", "-c",
         f"SET lock_timeout='300ms'; UPDATE isp.tenants SET status='paused' WHERE id='{TENANT}'"],
        capture_output=True, text=True, timeout=5,
    )
    assert result.returncode and "lock timeout" in result.stderr, result.stderr
finally:
    done(child)

sql("UPDATE isp.wireguard_reporting_control SET reporting_enabled=true; SELECT isp.wireguard_begin_epoch()")
sql(f"SELECT isp.wireguard_record_observation(1,1,{REV},clock_timestamp(),{PAYLOAD})")
assert sql(f"SELECT {READY}") == "t"

# Reporter holds control and FK key-share, not revision or allocator.
child = holding("applied_report_hold", f"BEGIN; SELECT isp.wireguard_record_observation(1,2,{REV},clock_timestamp(),{PAYLOAD}); SELECT pg_sleep(5); COMMIT")
try:
    sql(f"""SET lock_timeout='500ms';
        UPDATE isp.wireguard_peers SET revoked_at=clock_timestamp() WHERE id='{PEER}';
        INSERT INTO isp.wireguard_peers(tenant_id,router_id,id,public_key,created_by)
        VALUES('{TENANT}','{ROUTER}','00000000-0000-0000-0000-000000000403',
        decode(repeat('03',32),'hex'),'00000000-0000-0000-0000-000000000201');
        UPDATE isp.tenants SET status='paused' WHERE id='{TENANT}';
        UPDATE isp.tenants SET status='active' WHERE id='{TENANT}';""")
finally:
    done(child)
assert sql(f"SELECT {READY}") == "f"
sql(f"SELECT isp.wireguard_record_observation(1,3,{REV},clock_timestamp(),{PAYLOAD})")
assert sql(f"SELECT {READY}") == "t"

# A statement retains its snapshot across a concurrent committed retirement.
child = holding("applied_readiness_hold", f"SELECT pg_sleep(5), {READY}")
try:
    sql(f"SET lock_timeout='500ms'; UPDATE isp.routers SET retired_at=clock_timestamp() WHERE id='{ROUTER}'")
finally:
    prior = done(child)
assert prior == "|t", prior
assert sql(f"SELECT {READY}") == "f"
print("PASS: applied-state concurrency and statement snapshot")
