#!/usr/bin/env bash
# Runs the scenarios of crates/core/tests/sync/accounts.rs with real accounts
# (CI). Each account is in the variable TEST_ACCOUNT_<PROVIDER>, from
# scripts/test-account.sh. The providers run at the same time, and the tests of
# one provider one after the other.
#
#   scripts/test-accounts.sh onedrive koofr
set -euo pipefail
cd "$(dirname "$0")/.."

cargo test --locked -p drivecraft-core --test sync --no-run
logs=$(mktemp -d)
trap 'rm -rf "$logs"' EXIT
running=()
for provider in "$@"; do
  name=TEST_ACCOUNT_$(echo "$provider" | tr '[:lower:]' '[:upper:]')
  if [ -z "${!name:-}" ]; then
    echo "::warning::No secret $name: nothing was tested with a real account."
    continue
  fi
  (
    export "DRIVECRAFT_$name=${!name}"
    cargo test --locked -p drivecraft-core --test sync -- \
      "accounts::real_${provider}::" --test-threads=1 >"$logs/$provider" 2>&1 &&
      touch "$logs/$provider.ok"
  ) &
  running+=("$provider")
done
wait
failed=0
for provider in ${running[@]+"${running[@]}"}; do
  echo "::group::$provider"
  cat "$logs/$provider"
  echo "::endgroup::"
  if [ ! -e "$logs/$provider.ok" ]; then
    echo "::error::A test with the real $provider account failed."
    failed=1
  fi
done
exit "$failed"
