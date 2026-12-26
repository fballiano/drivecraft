#!/bin/bash
# Signs in to a test account, and saves the sign-in as a GitHub secret for the
# tests with real accounts. Run it in your own terminal, not through an
# assistant: you type a password or open a sign-in page.
#
#   scripts/test-account.sh onedrive     # again before 90 days end
#   scripts/test-account.sh dropbox
#   scripts/test-account.sh mega
#   scripts/test-account.sh koofr
#
# Use a new account that has no files of yours. The script shows what is in the
# account, asks if it is the test account, and makes the folder "drivecraft-ci".
# The tests use only that folder.
# No password goes to a file or to a command line in plain text, and the
# script deletes its files at the end.
set -euo pipefail
set +x
umask 077

provider="${1:-}"
case "$provider" in
  onedrive | dropbox | mega | koofr) ;;
  *)
    echo "Use: $0 onedrive|dropbox|mega|koofr" >&2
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
# The bash of macOS (3.2) does not read quotes in "$(...)" correctly.
bundle_dirs() {
  cargo build --locked --quiet -p drivecraft-rclone-bundle --message-format=json |
    sed -n 's/.*"out_dir":"\([^"]*rclone-bundle[^"]*\)".*/\1/p'
}
bundle=$(bundle_dirs | tail -1)
rclone=$(find "$bundle" -type f \( -name rclone -o -name rclone.exe \) | head -1)
[ -x "$rclone" ] || {
  echo "The bundled rclone is missing." >&2
  exit 1
}

work="$(mktemp -d)"
signin=
trap '[ -z "$signin" ] || kill "$signin" 2>/dev/null; rm -rf "$work"' EXIT
export RCLONE_CONFIG="$work/rclone.conf"
fail() {
  echo "$1 Nothing was saved." >&2
  exit 1
}

if [ "$provider" = onedrive ] || [ "$provider" = dropbox ]; then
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
  touch "$work/out"
  PATH="$work/bin:$PATH" "$rclone" config create "$provider" "$provider" \
    >"$work/out" </dev/null &
  signin=$!
  disown "$signin" # No message from bash when it stops.
  # OneDrive: rclone takes the first drive of the account. When that is a
  # wrong one, it tries again without end, but the token is saved (AGENTS.md,
  # "The OneDrive drive").
  while kill -0 "$signin" 2>/dev/null; do
    grep -q "^Failed to query" "$work/out" && kill "$signin" 2>/dev/null
    sleep 1
  done
  signin=
  grep -q '^token = .*"access_token"' "$RCLONE_CONFIG" 2>/dev/null ||
    fail "The sign-in failed."
fi
if [ "$provider" = onedrive ]; then
  echo "Looking for the OneDrive of the account..."
  # The token goes through a pipe, not to a command line.
  token=$(sed -n 's/^token = .*"access_token":"\([^"]*\)".*/\1/p' "$RCLONE_CONFIG")
  printf 'header = "Authorization: Bearer %s"\n' "$token" |
    curl -sS -K - -o "$work/drive" \
      'https://graph.microsoft.com/v1.0/me/drive?$select=id,driveType' ||
    fail "Cannot connect to Microsoft."
  unset token
  drive=$(sed -n 's/.*"id":"\([^"]*\)".*/\1/p' "$work/drive")
  kind=$(sed -n 's/.*"driveType":"\([^"]*\)".*/\1/p' "$work/drive")
  [ -n "$drive" ] && [ -n "$kind" ] || {
    sed -n 's/.*\("message":"[^"]*"\).*/\1/p' "$work/drive" >&2
    fail "Microsoft gave no OneDrive for this account."
  }
  sed '/^drive_id = /d; /^drive_type = /d; /^$/d' "$RCLONE_CONFIG" >"$work/new"
  printf 'drive_id = %s\ndrive_type = %s\n' "$drive" "$kind" >>"$work/new"
  mv "$work/new" "$RCLONE_CONFIG"
elif [ "$provider" = dropbox ]; then
  # Without it, the sign-in ends after a few hours.
  grep -q '"refresh_token":"[^"]' "$RCLONE_CONFIG" ||
    fail "Dropbox gave no token that stays."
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
"$rclone" lsf "$provider:" >"$work/files" 2>"$work/error" || {
  tail -2 "$work/error" >&2
  fail "The sign-in does not work."
}
if ! grep -qx "drivecraft-ci/" "$work/files"; then
  echo "The account has $(wc -l <"$work/files" | tr -d ' ') files and folders in its root:"
  head -20 "$work/files" | sed 's/^/  /'
  read -rp "Is this the new test account, with no files of yours? [y/N] " answer
  [ "$answer" = y ] || [ "$answer" = Y ] || fail "Stopped."
  "$rclone" mkdir "$provider:drivecraft-ci" 2>"$work/error" || {
    tail -2 "$work/error" >&2
    fail "Cannot make the folder \"drivecraft-ci\"."
  }
fi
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
