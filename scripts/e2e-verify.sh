#!/bin/sh
set -eu

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
MANIFEST="$ROOT/Cargo.toml"
OFFLINE="${KANSO_E2E_OFFLINE:-0}"
NOCAPTURE="${KANSO_E2E_NOCAPTURE:-0}"

usage() {
    cat <<EOF
Usage: $(basename "$0") [options]

Run the Kanso E2E verification suite (always-on + Tiers 4, 1, 2, 3).

Options:
  --offline     Pass --offline to cargo test and set CARGO_NET_OFFLINE=true
  --nocapture   Pass --nocapture to test binaries
  -h, --help    Show this help message
EOF
}

for arg in "$@"; do
    case "$arg" in
        --offline) OFFLINE=1 ;;
        --nocapture) NOCAPTURE=1 ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            printf 'Unknown option: %s\n' "$arg" >&2
            usage >&2
            exit 1
            ;;
    esac
done

if [ -d "$HOME/.cargo/bin" ]; then
    export PATH="$HOME/.cargo/bin:$PATH"
fi
if command -v rustup >/dev/null 2>&1; then
    RUSTUP_RUSTC="$(rustup which rustc 2>/dev/null || true)"
    if [ -n "$RUSTUP_RUSTC" ] && [ -x "$RUSTUP_RUSTC" ]; then
        export PATH="$(dirname "$RUSTUP_RUSTC"):$PATH"
    fi
fi

if [ "$OFFLINE" = "1" ]; then
    export CARGO_NET_OFFLINE=true
fi

run_step() {
    label="$1"
    shift
    printf '==> [E2E] %s...\n' "$label"
    if "$@"; then
        printf '==> [PASS] %s\n' "$label"
    else
        status=$?
        printf '==> [FAIL] %s (exit %d)\n' "$label" "$status" >&2
        exit "$status"
    fi
}

run_cargo_test() {
    label="$1"
    shift
    if [ "$OFFLINE" = "1" ]; then
        run_step "$label" cargo test --manifest-path "$MANIFEST" --offline "$@"
    else
        run_step "$label" cargo test --manifest-path "$MANIFEST" "$@"
    fi
}

if [ "$NOCAPTURE" = "1" ]; then
    run_cargo_test "Always-on xtask unit & pre-M6 E2E invariants" -p xtask --tests -- --nocapture
else
    run_cargo_test "Always-on xtask unit & pre-M6 E2E invariants" -p xtask --tests
fi

# Run e2e_tier4 first so scripts/build-switch2.sh refreshes .a and .nro artifacts
# before e2e_tier1 and e2e_tier3 validate them.
for tier in e2e_tier4 e2e_tier1 e2e_tier2 e2e_tier3; do
    if [ "$NOCAPTURE" = "1" ]; then
        run_cargo_test "Post-M6 $tier" -p xtask --test "$tier" -- --ignored --nocapture
    else
        run_cargo_test "Post-M6 $tier" -p xtask --test "$tier" -- --ignored
    fi
done

printf '==> [OK] All Kanso E2E verification tiers passed.\n'
