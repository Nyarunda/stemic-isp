"""CI-only concurrency checks for migration 0017 against the disposable billing_ci DB.

Real parallel sessions against committed data: the wallet lock must serialise
debits so a balance never goes below zero, a payment key is accepted once, and
an invoice is settled once.
"""
import os
import subprocess

if os.environ.get("PGDATABASE") != "billing_ci" or os.environ.get("CI") != "true":
    raise SystemExit("requires the disposable CI database billing_ci")

C1 = "00000000-0000-0000-0000-000000009301"
C2 = "00000000-0000-0000-0000-000000009302"
T = "00000000-0000-0000-0000-000000009001"


def sql(query):
    return subprocess.check_output(["psql", "-XqAt", "-v", "ON_ERROR_STOP=1", "-c", query], text=True, timeout=30).strip()


def race(queries):
    """Start every statement at once; return (ok, failed-with-message) lists."""
    procs = [
        subprocess.Popen(["psql", "-XqAt", "-v", "ON_ERROR_STOP=1", "-c", q],
                         stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        for q in queries
    ]
    ok, failed = [], []
    for proc in procs:
        out, err = proc.communicate(timeout=60)
        (failed if proc.returncode else ok).append(err if proc.returncode else out)
    return ok, failed


def wallet(customer):
    return int(sql(f"SELECT balance_minor FROM isp.wallets WHERE customer_id='{customer}'"))


# 1. Eight racing debits of 30000 against a 100000 wallet: exactly three fit.
sql(f"SELECT ci.pay('{C1}', 100000, 'seed-1', 'SEED1')")
assert wallet(C1) == 100000
ok, failed = race([f"SELECT ci.debit('{C1}', 30000, 'debit-{i}', 0.4)" for i in range(8)])
assert len(ok) == 3 and len(failed) == 5, (len(ok), len(failed), failed[:1])
assert all("below zero" in message for message in failed), failed
assert wallet(C1) == 10000
# The movement history agrees with the balance and never dips below zero.
assert sql(f"SELECT coalesce(sum(amount_minor),0) FROM isp.wallet_movements WHERE customer_id='{C1}'") == "10000"
assert sql(f"SELECT min(balance_after_minor) >= 0 FROM isp.wallet_movements WHERE customer_id='{C1}'") == "t"
assert sql(f"SELECT count(*) = count(DISTINCT wallet_revision) FROM isp.wallet_movements WHERE customer_id='{C1}'") == "t"

# 2. Six racing payments with one idempotency key and one receipt: one row.
ok, failed = race([f"SELECT ci.pay('{C1}', 5000, 'same-key', 'SAMEREF', 0.3)" for _ in range(6)])
assert len(ok) == 1 and len(failed) == 5, (len(ok), len(failed))
assert all("duplicate key" in message for message in failed), failed
assert sql("SELECT count(*) FROM isp.payments WHERE idempotency_key='same-key'") == "1"
assert wallet(C1) == 15000

# 3. A different key but the same receipt number is also one payment.
ok, failed = race([f"SELECT ci.pay('{C1}', 100, 'key-a', 'REC-X', 0.3)", f"SELECT ci.pay('{C1}', 100, 'key-b', 'REC-X', 0.3)"])
assert len(ok) == 1 and len(failed) == 1, (len(ok), len(failed))
assert wallet(C1) == 15100

# 4. Four racing settlements of one invoice: it settles once; the wallet is debited once.
sql(f"SELECT ci.pay('{C2}', 30000, 'seed-2', 'SEED2')")
invoice = sql("SELECT ci.invoice()")
ok, failed = race([f"SELECT ci.settle('{invoice}', 0.4)" for _ in range(4)])
assert len(ok) == 1 and len(failed) == 3, (len(ok), len(failed), failed[:1])
assert sql(f"SELECT count(*) FROM isp.invoice_settlements WHERE invoice_id='{invoice}'") == "1"
assert wallet(C2) == 20000

# 5. Reconciliation after all of it: wallets equal the Customer wallets journal balance.
assert sql(f"""SELECT (SELECT sum(balance_minor) FROM isp.wallets WHERE tenant_id='{T}')
    = (SELECT sum(l.credit_minor - l.debit_minor) FROM isp.journal_lines l
       JOIN isp.accounts a ON a.tenant_id=l.tenant_id AND a.id=l.account_id
       WHERE l.tenant_id='{T}' AND a.code='2100')""") == "t"
print("PASS: billing concurrency")
