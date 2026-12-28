#!/usr/bin/env bash
# Decide whether the tree is good. Stops at the first failure.
#
#   tools/check/run.sh          everything: format, lint, tests, shell scripts
#   tools/check/run.sh --fast   format, and the tests that need no interface, for use while editing
#   tools/check/run.sh --full   everything, and then the long measurements of the receiver
#
# A plain `cargo test` leaves out the interface tests, which need the `render` feature.
set -euo pipefail
cd "$(dirname "$0")/../.."

fast=no
full=no
case "${1:-}" in
    "") ;;
    --fast) fast=yes ;;
    --full) full=yes ;;
    -h | --help) sed -n '2,8s/^# \{0,1\}//p' "$0"; exit 0 ;;
    *) echo "check: unknown option $1" >&2; exit 2 ;;
esac

step() {
    echo "== $1"
    shift
    "$@" || { echo "check: FAILED: $*" >&2; exit 1; }
}

headless=(--no-default-features --features "voice,sdrplay")

step "format" cargo fmt --check
if [ "$fast" = no ]; then
    step "lint, headless" cargo clippy --locked --all-targets "${headless[@]}" -- -D warnings
    step "lint, with the interface" cargo clippy --locked --all-targets --features render -- -D warnings
fi
step "tests, headless" cargo test --locked --quiet "${headless[@]}"
if [ "$fast" = yes ]; then
    echo "check: fast checks passed. Run without --fast before committing."
    exit 0
fi
step "tests, with the interface" cargo test --locked --quiet --features render
if command -v shellcheck >/dev/null; then
    find tools -name '*.sh' -print0 | step "shell scripts" xargs -0 shellcheck
else
    echo "== shell scripts: SKIPPED, shellcheck is not installed"
fi
if [ "$full" = yes ]; then
    # Only these: the other ignored tests need a receiver.
    step "long measurements" cargo test --locked --release "${headless[@]}" \
        --test phy_curves --test phy_carrier --test lower_mac_soft --test voice_reception -- --ignored --nocapture --skip time_for
    # Alone, or the others would slow it down.
    step "time per second of signal" cargo test --locked --release "${headless[@]}" \
        --test phy_curves -- --ignored --nocapture time_for
fi
echo "check: all passed"
