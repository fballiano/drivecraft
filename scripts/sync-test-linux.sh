#!/usr/bin/env bash
# Runs the sync tests of the core (crates/core/tests/sync) on Linux, in
# Docker, from macOS or Linux. Linux file systems keep the exact Unicode form
# and the letter case of a name, so some cases run only there.
#
#   scripts/sync-test-linux.sh [arguments of the test binary]
#
# The target folder is the Docker volume drivecraft-sync-target, so the build
# of this computer does not change.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
# Without these two rights, a file without read permission is unreadable for root
# too, as for a normal user.
docker run --rm --init --cap-drop DAC_OVERRIDE --cap-drop DAC_READ_SEARCH \
    -e DRIVECRAFT_SYNC_SEEDS \
    -v "$root":/src:ro \
    -v drivecraft-sync-target:/target \
    -v drivecraft-cargo:/usr/local/cargo/registry \
    -e CARGO_TARGET_DIR=/target -w /src \
    rust:1 \
    cargo test --locked -p drivecraft-core --test sync -- "$@"
