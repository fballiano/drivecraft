#!/bin/bash
# Signs in to a test account, and saves the sign-in as a GitHub secret for the
# tests with real accounts. Run it in your own terminal, not through an
# assistant: you type a password or open a sign-in page.
#
#   scripts/test-account.sh onedrive     # again before 90 days end
#   scripts/test-account.sh mega
#   scripts/test-account.sh koofr
#
# Use a new account that has no files of yours. Make the folder
# "drivecraft-ci" in its root first: the script refuses an account without it.
# No password goes to a file or to a command line in plain text, and the
# script deletes its files at the end.
set -euo pipefail
set +x
umask 077

provider="${1:-}"
case "$provider" in
  onedrive | mega | koofr) ;;
  *)
    echo "Use: $0 onedrive|mega|koofr" >&2
    exit 2
    ;;
esac
repo="${DRIVECRAFT_REPO:-fballiano/drivecraft}"
secret="TEST_ACCOUNT_$(echo "$provider" | tr '[:lower:]' '[:upper:]')"
cd "$(dirname "$0")/.."

gh auth status >/dev/null 2>&1 || {
  echo "Sign in to GitHub first: gh auth login" >&2
  exit 1
}
echo "Preparing the bundled rclone..."
rclone="$(cargo build --locked --quiet -p drivecraft-rclone-bundle --message-format=json |
  sed -n 's/.*"out_dir":"\([^"]*rclone-bundle[^"]*\)".*/\1/p' | tail -1)"
rclone="$(find "$rclone" -name rclone -type f | head -1)"
[ -x "$rclone" ] || {
  echo "The bundled rclone is missing." >&2
  exit 1
}

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
export RCLONE_CONFIG="$work/rclone.conf"
fail() {
  echo "$1 Nothing was saved." >&2
  exit 1
}

if [ "$provider" = onedrive ]; then
  echo
  echo "Open the address below in a PRIVATE browser window, and sign in with the"
  echo "test account. A usual window can take your own account."
  echo
  # The new remote with its token goes to the standard output: not shown.
  # rclone opens the usual browser with these programs.
  mkdir "$work/bin"
  for name in open xdg-open; do
    printf '#!/bin/sh\nexit 0\n' >"$work/bin/$name"
    chmod +x "$work/bin/$name"
  done
  PATH="$work/bin:$PATH" "$rclone" config create onedrive onedrive >"$work/out" ||
    fail "The sign-in failed."
else
  read -rp "Email of the test account: " user
  what="Password"
  [ "$provider" = koofr ] && what="App password (app.koofr.net/app/admin/preferences/password)"
  read -rsp "$what: " pass
  echo
  key=$([ "$provider" = koofr ] && echo password || echo pass)
  {
    printf '[%s]\ntype = %s\nuser = %s\n' "$provider" "$provider" "$user"
    [ "$provider" = koofr ] && printf 'provider = koofr\n'
    printf '%s = %s\n' "$key" "$(printf '%s' "$pass" | "$rclone" obscure -)"
  } >"$RCLONE_CONFIG"
  unset pass
fi

echo "Checking the account..."
"$rclone" lsf --dirs-only "$provider:" >"$work/folders" 2>"$work/error" || {
  tail -2 "$work/error" >&2
  fail "The sign-in does not work."
}
grep -qx "drivecraft-ci/" "$work/folders" ||
  fail "The account has no folder \"drivecraft-ci\". Is it the test account?"
if [ "$provider" = mega ]; then
  # Only the session stays, as in DriveCraft: no password in GitHub.
  grep -q "^session_id = ." "$RCLONE_CONFIG" || fail "MEGA gave no session."
  sed "/^pass = /d" "$RCLONE_CONFIG" >"$work/session"
  mv "$work/session" "$RCLONE_CONFIG"
  "$rclone" lsf "$provider:" >/dev/null 2>"$work/error" ||
    fail "The session does not work without the password."
fi

gh secret set "$secret" --repo "$repo" <"$RCLONE_CONFIG"
echo "Saved as $secret in $repo."
