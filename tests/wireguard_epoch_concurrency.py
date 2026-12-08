"""CI-only PostgreSQL session/epoch contracts; no host or network effects."""
import os
import queue
import subprocess
import threading

if os.environ.get("CI") != "true" or os.environ.get("PGDATABASE") != "epoch_issuance_ci":
    raise SystemExit("requires isolated CI database")

AGENT = "isp_wg_agent"
VERIFIER = "isp_wg_verifier"
ISSUE_SIG = "isp.wireguard_issue_bound_epoch(uuid,uuid,uuid,uuid,uuid)"
VERIFY_SIG = "isp.wireguard_verify_bound_epoch(bigint,uuid,uuid,uuid,uuid,uuid)"
REPORT_SIG = (
    "isp.wireguard_report_bound_epoch(bigint,uuid,uuid,uuid,uuid,uuid,"
    "bigint,bigint,timestamptz,jsonb)"
)
KEY = "1398036295,1"
BASE = [
    "00000000-0000-0000-0000-000000000101",
    "00000000-0000-0000-0000-000000000102",
    "00000000-0000-0000-0000-000000000103",
]


def env(role=None):
    result = dict(os.environ)
    if role:
        result["PGUSER"] = role
        # Throwaway CI-only logins, never used by any service.
        result["PGPASSWORD"] = "ci_epoch_fixture_only"
    return result


def sql(query, role=None):
    return subprocess.check_output(
        ["psql", "-XqAt", "-v", "ON_ERROR_STOP=1", "-c", query],
        env=env(role), text=True, timeout=15,
    ).strip()


def refusal(expression, code):
    # Expected failures must have the exact SQLSTATE, not any arbitrary error.
    return f"""DO $$
    BEGIN
        BEGIN
            PERFORM {expression};
            RAISE EXCEPTION 'unexpected success';
        EXCEPTION WHEN SQLSTATE '{code}' THEN NULL;
        END;
    END
    $$;"""


def args(n, base=BASE):
    ids = [*base, f"00000000-0000-0000-0001-{n:012d}",
           f"00000000-0000-0000-0002-{n:012d}"]
    return ",".join(f"'{value}'::uuid" for value in ids)


def issue(n, base=BASE):
    return f"isp.wireguard_issue_bound_epoch({args(n, base)})"


def verify(epoch, n, base=BASE):
    return f"isp.wireguard_verify_bound_epoch({epoch},{args(n, base)})"


def report(epoch, n):
    return f"isp.wireguard_report_bound_epoch({epoch},{args(n)},1,1,clock_timestamp(),'[]')"


class Session:
    """Original psql backend, explicit commit/rollback, bounded reads."""

    def __enter__(self):
        self.proc = subprocess.Popen(
            ["psql", "-XqAt", "-v", "ON_ERROR_STOP=1"],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            env=env(AGENT), text=True, bufsize=1,
        )
        self.lines = queue.Queue()
        self.counter = 0

        def read():
            for line in self.proc.stdout:
                self.lines.put(line.rstrip("\n"))
            self.lines.put(None)

        self.reader = threading.Thread(target=read, daemon=True)
        self.reader.start()
        self.run("SET statement_timeout='4s'; SET lock_timeout='3s';")
        return self

    def run(self, query):
        self.counter += 1
        marker = f"__END_{self.counter}__"
        self.proc.stdin.write(query + "\n\\echo " + marker + "\n")
        self.proc.stdin.flush()
        output = []
        while True:
            line = self.lines.get(timeout=10)
            if line == marker:
                return "\n".join(output)
            if line is None:
                raise AssertionError("session exited: " + "\n".join(output))
            output.append(line)

    def __exit__(self, *_):
        if self.proc.poll() is None:
            self.proc.terminate()
        try:
            self.proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait(timeout=5)
        self.reader.join(timeout=5)
        self.proc.stdin.close()
        self.proc.stdout.close()


def current_epoch():
    return int(sql("SELECT current_epoch FROM isp.wireguard_reporting_control"))


def live(epoch, n):
    return sql(f"SELECT {verify(epoch, n)}", VERIFIER) == "t"


# Fresh migration leaves the installation empty, reporting disabled and
# wrappers/raw functions unavailable to the application.
assert sql("SELECT count(*) FROM isp.wireguard_epoch_installation") == "0"
assert current_epoch() == 0
assert sql("SELECT reporting_enabled FROM isp.wireguard_reporting_control") == "f"
for signature in [ISSUE_SIG, VERIFY_SIG, REPORT_SIG,
                  "isp.wireguard_begin_epoch()",
                  "isp.wireguard_record_observation(bigint,bigint,bigint,timestamptz,jsonb)"]:
    assert sql(f"SELECT has_function_privilege('isp_app','{signature}','EXECUTE')") == "f"

# These roles and their grants exist ONLY in this disposable service.
for role in [AGENT, VERIFIER]:
    sql(f"""CREATE ROLE {role} LOGIN NOINHERIT NOSUPERUSER NOCREATEROLE
        NOCREATEDB NOBYPASSRLS PASSWORD 'ci_epoch_fixture_only';
        GRANT CONNECT ON DATABASE epoch_issuance_ci TO {role};
        GRANT USAGE ON SCHEMA isp TO {role};""")
    for signature in [ISSUE_SIG, VERIFY_SIG, REPORT_SIG]:
        assert sql(f"SELECT has_function_privilege('{role}','{signature}','EXECUTE')") == "f"

sql(f"GRANT EXECUTE ON FUNCTION {ISSUE_SIG},{REPORT_SIG} TO {AGENT}")
sql(f"GRANT EXECUTE ON FUNCTION {VERIFY_SIG} TO {VERIFIER}")
# The report grant is a CI simulation only; never included in migration.
assert sql(refusal(issue(1), "42501")) == ""
assert sql(refusal(issue(1), "42501"), VERIFIER) == ""
assert sql(refusal(verify(1, 1), "42501"), AGENT) == ""
assert sql(refusal("isp.wireguard_begin_epoch()", "42501"), AGENT) == ""
assert sql(refusal(
    "isp.wireguard_record_observation(1,1,1,clock_timestamp(),'[]')", "42501"
), AGENT) == ""
for role in [AGENT, VERIFIER]:
    assert sql(f"""SELECT NOT has_table_privilege('{role}','isp.wireguard_epoch_issuance','SELECT')
        AND NOT has_table_privilege('{role}','isp.wireguard_reporting_control','UPDATE')
        AND NOT has_table_privilege('{role}','isp.wireguard_applied_state','UPDATE')""") == "t"

with Session() as issuer:
    assert issuer.run(f"SELECT pg_try_advisory_lock({KEY});") == "t"
    assert issuer.run(refusal(issue(1), "55000")) == ""  # not provisioned
sql("INSERT INTO isp.wireguard_epoch_installation(installation_id,resource_id,primary_incarnation)"
    f" VALUES ('{BASE[0]}','{BASE[1]}','{BASE[2]}')")
sql("UPDATE isp.wireguard_reporting_control SET reporting_enabled=true")
with Session() as issuer:
    assert issuer.run(f"SELECT pg_try_advisory_lock({KEY});") == "t"
    assert issuer.run(refusal(issue(1), "55000")) == ""  # missing stats visibility
assert current_epoch() == 0

# The owner/migrator already owns all wrapper objects. Inherit only the
# restricted agent role's identity visibility, not all cluster statistics.
# Never grant the reverse relationship or pg_read_all_stats.
sql(f"GRANT {AGENT} TO isp_migrator WITH INHERIT TRUE, SET FALSE")
try:
    assert sql(f"SELECT pg_has_role('isp_migrator','{AGENT}','USAGE')") == "t"
    assert sql(f"SELECT pg_has_role('{AGENT}','isp_migrator','MEMBER')") == "f"
    assert sql("SELECT pg_has_role('isp_migrator','pg_read_all_stats','USAGE')") == "f"

    # Absent, shared, and bigint-namespace advisory locks are not authority.
    for lock in ["", f"SELECT pg_advisory_lock_shared({KEY});",
                 "SELECT pg_advisory_lock(1398036295::bigint);"]:
        with Session() as issuer:
            if lock:
                issuer.run(lock)
            assert issuer.run(refusal(issue(1), "55000")) == ""
    with Session() as issuer:
        assert issuer.run(f"SELECT pg_try_advisory_lock({KEY});") == "t"
        issuer.run("BEGIN READ ONLY;")
        assert issuer.run(refusal(issue(1), "25000")) == ""
        issuer.run("ROLLBACK;")
        issuer.run("BEGIN ISOLATION LEVEL REPEATABLE READ;")
        assert issuer.run(refusal(issue(1), "25000")) == ""
        issuer.run("ROLLBACK;")
        bad_base = [*BASE[:2], "00000000-0000-0000-0000-000000000999"]
        assert issuer.run(refusal(issue(1, bad_base), "55000")) == ""
        sql("UPDATE isp.wireguard_reporting_control SET reporting_enabled=false")
        assert issuer.run(refusal(issue(1), "55000")) == ""
        sql("UPDATE isp.wireguard_reporting_control SET reporting_enabled=true")

        # Issuance pending inside a transaction. A separate verifier cannot
        # observe it before commit, and even the issuer cannot report yet.
        issuer.run("BEGIN;")
        assert issuer.run(f"SELECT {issue(1)};") == "1"
        assert issuer.run(refusal(report(1, 1), "55000")) == ""
        assert not live(1, 1)
        assert current_epoch() == 0
        with Session() as contender:
            assert contender.run(f"SELECT pg_try_advisory_lock({KEY});") == "f"
            assert contender.run(refusal(issue(2), "55000")) == ""
        issuer.run("COMMIT;")
        assert live(1, 1)
        assert not live(1, 2)
        assert sql(f"SELECT {verify(1, 1, bad_base)}", VERIFIER) == "f"
        assert issuer.run(refusal(issue(2), "55000")) == ""  # same backend
        with Session() as contender:
            assert contender.run(refusal(report(1, 1), "55000")) == ""
        # Report is a simulated empty observation, not a local-journal proof.
        assert issuer.run(f"SELECT ({report(1, 1)}->>'changed')::int;") == "0"
        assert issuer.run(f"SELECT pg_advisory_unlock({KEY});") == "t"
        assert not live(1, 1)
        assert issuer.run(refusal(report(1, 1), "55000")) == ""
    assert current_epoch() == 1

    # A transaction-scoped advisory lock can look identical to a session
    # lock inside a transaction; after commit the verifier MUST reject it.
    with Session() as issuer:
        issuer.run("BEGIN;")
        assert issuer.run(f"SELECT pg_try_advisory_xact_lock({KEY});") == "t"
        assert issuer.run(f"SELECT {issue(2)};") == "2"
        assert not live(2, 2)
        issuer.run("COMMIT;")
        assert not live(2, 2)
    assert current_epoch() == 2

    # A committed epoch is burned even if the helper never acknowledges it.
    # A rolled-back issuance is invisible and cannot be admitted.
    with Session() as issuer:
        assert issuer.run(f"SELECT pg_try_advisory_lock({KEY});") == "t"
        issuer.run("BEGIN;")
        assert issuer.run(f"SELECT {issue(3)};") == "3"
        assert not live(3, 3)
        issuer.run("ROLLBACK;")
        assert current_epoch() == 2
        assert issuer.run(refusal(issue(1), "55000")) == ""  # old challenge/controller
        assert issuer.run(f"SELECT {issue(4)};") == "3"
        assert live(3, 4)
        assert not live(1, 1)
        sql("UPDATE isp.wireguard_reporting_control SET reporting_enabled=false")
        assert not live(3, 4)
        sql("UPDATE isp.wireguard_reporting_control SET reporting_enabled=true")
        assert not live(3, 4)
        assert issuer.run(refusal(issue(5), "55000")) == ""
    # Re-enable alone never reactivates previous epoch. New session required.
    with Session() as issuer:
        assert issuer.run(f"SELECT pg_try_advisory_lock({KEY});") == "t"
        assert issuer.run(f"SELECT {issue(5)};") == "4"
        assert live(4, 5)
    assert not live(4, 5)  # backend exited, lock gone
    assert current_epoch() == 4
    assert sql("SELECT count(*) FROM isp.wireguard_epoch_issuance") == "4"
finally:
    sql(f"REVOKE {AGENT} FROM isp_migrator")

print("PASS: database-bound epoch issuance, independent verification and concurrency")
