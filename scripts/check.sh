#!/bin/sh
# Local checks that mirror CI, in CI's order. Works without a network and
# without a full toolchain: each step runs only if its tool exists, and the
# summary says what was skipped, so a green run is never mistaken for a
# complete one.
#
#   scripts/check.sh            check formatting, clippy, tests, frontend build
#   scripts/check.sh fmt        formatting only (needs only rustfmt)
#   scripts/check.sh --fix      rewrite formatting first, then check
#   scripts/check.sh --no-web   skip the frontend
#
# Database integration tests run only when TEST_DATABASE_URL and
# TEST_MIGRATION_URL are both set; otherwise they skip themselves (the same
# way they do in the Rust test binaries).
set -u

cd "$(dirname "$0")/.."

fix=0
only=""
web=1
for arg in "$@"; do
    case "$arg" in
        --fix) fix=1 ;;
        --no-web) web=0 ;;
        fmt|rust|web) only="$arg" ;;
        -h|--help) sed -n '2,15p' "$0"; exit 0 ;;
        *) echo "unknown argument: $arg" >&2; exit 64 ;;
    esac
done

# rust-toolchain.toml pins an exact version. If that version is not
# installed and cannot be downloaded (offline), fall back to whatever stable
# toolchain exists, for formatting at least.
if command -v rustup >/dev/null 2>&1 && [ -z "${RUSTUP_TOOLCHAIN:-}" ]; then
    pinned="$(sed -n 's/^channel *= *"\(.*\)"/\1/p' rust-toolchain.toml 2>/dev/null)"
    if [ -n "$pinned" ] && ! rustup toolchain list 2>/dev/null | grep -q "^$pinned"; then
        echo "note: pinned toolchain $pinned is not installed; using stable"
        RUSTUP_TOOLCHAIN=stable
        export RUSTUP_TOOLCHAIN
    fi
fi

failed=0
skipped=""
ran=""

step() { # name, command...
    name="$1"; shift
    echo "== $name"
    if "$@"; then
        ran="$ran
  ok       $name"
    else
        ran="$ran
  FAILED   $name"
        failed=1
    fi
}

skip() { # name, reason
    echo "== $1: skipped ($2)"
    skipped="$skipped
  skipped  $1 ($2)"
}

have() { command -v "$1" >/dev/null 2>&1; }

rust_files() { git ls-files '*.rs'; }

run_fmt() {
    if have cargo && cargo fmt --version >/dev/null 2>&1; then
        if [ "$fix" = 1 ]; then step "cargo fmt --all" cargo fmt --all; fi
        step "cargo fmt --all --check" cargo fmt --all --check
    elif have rustfmt; then
        # No cargo: format files directly. Each file is checked on its own,
        # and its modules are followed, as CI would.
        if [ "$fix" = 1 ]; then
            step "rustfmt (fix)" sh -c 'git ls-files "*.rs" | xargs rustfmt --edition 2021'
        fi
        step "rustfmt --check" sh -c 'git ls-files "*.rs" | xargs rustfmt --edition 2021 --check'
    else
        skip "formatting" "neither cargo fmt nor rustfmt found"
    fi
}

run_rust() {
    if ! have cargo; then
        skip "clippy" "cargo not found"
        skip "tests" "cargo not found"
        return
    fi
    locked=""
    [ -f Cargo.lock ] && locked="--locked"
    step "cargo clippy" cargo clippy --workspace --all-targets $locked -- -D warnings
    if [ -n "${TEST_DATABASE_URL:-}" ] && [ -n "${TEST_MIGRATION_URL:-}" ]; then
        step "cargo test (with database)" cargo test --workspace $locked
    else
        step "cargo test (database tests skip themselves)" cargo test --workspace $locked
        skipped="$skipped
  note     database integration tests did not run: set TEST_DATABASE_URL and TEST_MIGRATION_URL"
    fi
}

run_web() {
    if [ "$web" = 0 ]; then return; fi
    if ! have npm; then skip "frontend build" "npm not found"; return; fi
    if [ ! -d frontend/node_modules ]; then
        skip "frontend build" "frontend/node_modules missing; run: (cd frontend && npm ci)"
        return
    fi
    step "frontend type-check and build" sh -c 'cd frontend && npm run build'
}

case "$only" in
    fmt) run_fmt ;;
    rust) run_fmt; run_rust ;;
    web) run_web ;;
    *) run_fmt; run_rust; run_web ;;
esac

echo
echo "Summary:$ran$skipped"
if [ "$failed" = 1 ]; then
    echo "RESULT: FAILED"
    exit 1
fi
if [ -n "$skipped" ]; then
    echo "RESULT: passed what could run (see skipped above); CI remains the final check"
else
    echo "RESULT: passed"
fi
