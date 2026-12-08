"""CI-only DB concurrency regression coverage for the mock scheduler."""
import os
import subprocess
import time

if os.environ.get("PGDATABASE") != "hotspot_mock_ci" or os.environ.get("CI") != "true":
    raise SystemExit("requires disposable CI database")

TENANT = "00000000-0000-0000-0000-000000028001"
USER = "00000000-0000-0000-0000-000000028100"
CLAIM = "00000000-0000-0000-0000-000000028900"
CMD = ["psql", "-XqAt", "-v", "ON_ERROR_STOP=1", "-c"]


def sql(query):
    return subprocess.check_output(CMD + [query], text=True, timeout=20).strip()


def router(n):
    return f"md5('mock-recovery-{n}')::uuid"


def scoped(role, query):
    return (
        f"BEGIN; SET LOCAL ROLE {role}; "
        f"SET LOCAL app.tenant_id='{TENANT}'; SET LOCAL app.system_worker='on'; "
        f"SET LOCAL lock_timeout='8s'; {query}; COMMIT"
    )


def enroll(n):
    return sql(scoped("isp_app", f"SELECT isp.router_job_enroll({router(n)})"))


def job(n):
    return sql(f"SELECT job_id FROM isp.router_jobs WHERE tenant_id='{TENANT}' AND router_id={router(n)}")


def operation(name, n, job_id):
    return f"SELECT isp.router_job_{name}({router(n)},'{job_id}')"


def operator(name, n, job_id):
    return sql(scoped("isp_migrator", operation(name, n, job_id)))


def terminal(n):
    sql(f"UPDATE isp.router_jobs SET state='terminal',last_result='tls' WHERE tenant_id='{TENANT}' AND router_id={router(n)}")


# Metadata-only fixtures; credentials are inert bytes, never decrypted.
sql(f"""
BEGIN;
INSERT INTO isp.tenant_data_keys(tenant_id,version,wrapped_key,kek_version)
    VALUES('{TENANT}',1,decode('01','hex'),1);
INSERT INTO isp.secrets(tenant_id,id,name,ciphertext,dek_version)
    SELECT '{TENANT}',gen_random_uuid(),'router.'||md5('mock-recovery-'||n)::uuid::text,
           decode('01','hex'),1 FROM generate_series(1,102) n;
INSERT INTO isp.routers(tenant_id,id,name,management_ip,tls_fingerprint,credential_name,created_by)
    SELECT '{TENANT}',md5('mock-recovery-'||n)::uuid,'Mock recovery '||n,
        inet '10.28.0.0'+n,repeat('1',64),'router.'||md5('mock-recovery-'||n)::uuid::text,'{USER}'
    FROM generate_series(1,102) n;
COMMIT;
""")
assert sql(scoped("isp_app", """
SELECT count(*) FROM (
    SELECT isp.router_job_enroll(md5('mock-recovery-'||n)::uuid) AS status
    FROM generate_series(1,100) n
) t WHERE status='enrolled'
""")) == "100"
assert enroll(101) == "full"
first = job(1)
terminal(1)
assert operator("archive", 1, first) == "archived"
assert enroll(1) == "archived"
sql(f"UPDATE isp.routers SET revision=revision+1 WHERE tenant_id='{TENANT}' AND id={router(1)}")
assert sql(scoped("isp_app", f"SELECT isp.router_read_claim({router(1)},'{CLAIM}')")) == "claimed"
assert operator("restore", 1, first) == "busy"
assert sql(scoped("isp_app", f"SELECT isp.router_read_finish({router(1)},'{CLAIM}')")) == "t"
assert enroll(101) == "enrolled"  # archive freed exactly one slot
assert operator("restore", 1, first) == "full"
second = job(2)
terminal(2)
assert operator("archive", 2, second) == "archived"
assert operator("restore", 1, first) == "restored"
assert job(1) != first
assert enroll(102) == "full"

# Archive and enrollment contend on the SAME capacity lock. Observe that
# enrollment is waiting before allowing the archive transaction to commit.
third = job(3)
terminal(3)
holder = subprocess.Popen(
    CMD + [scoped("isp_migrator", operation("archive", 3, third) + "; SELECT pg_sleep(4)")],
    env={**os.environ, "PGAPPNAME": "mock_archive_holder"},
    stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
)
contender = None
try:
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        if holder.poll() is not None:
            raise AssertionError(holder.communicate())
        if sql("SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE application_name='mock_archive_holder' AND wait_event='PgSleep')") == "t":
            break
        time.sleep(0.05)
    else:
        raise AssertionError("archive transaction did not reach synchronization point")
    contender = subprocess.Popen(
        CMD + [scoped("isp_app", f"SELECT isp.router_job_enroll({router(3)})")],
        env={**os.environ, "PGAPPNAME": "mock_enroll_contender"},
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
    )
    deadline = time.monotonic() + 3
    while time.monotonic() < deadline:
        if sql("SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE application_name='mock_enroll_contender' AND wait_event='advisory')") == "t":
            break
        if contender.poll() is not None:
            raise AssertionError(contender.communicate())
        time.sleep(0.05)
    else:
        raise AssertionError("enrollment did not contend with archive")
    out, err = holder.communicate(timeout=10)
    assert holder.returncode == 0 and "archived" in out, (out, err)
    out, err = contender.communicate(timeout=10)
    assert contender.returncode == 0 and out.strip() == "archived", (out, err)
finally:
    for child in (holder, contender):
        if child is not None and child.poll() is None:
            child.kill()
            child.communicate()
assert enroll(102) == "enrolled"
assert sql(f"SELECT count(*) FROM isp.router_jobs WHERE tenant_id='{TENANT}' AND state<>'archived'") == "100"
print("PASS: router recovery capacity and archive/enroll concurrency")
