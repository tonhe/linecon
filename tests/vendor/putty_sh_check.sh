#!/bin/bash
# Checks packaging/putty.sh against a small made-up upstream, with no network: check and update
# work with a patch that fits, and both refuse, changing nothing, when a patch doesn't fit or a
# git step fails.
set -euo pipefail
script=$(cd "$(dirname "$0")/../.." && pwd)/packaging/putty.sh
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL="$work/gitconfig"
git config --global user.name test
git config --global user.email test@example.invalid
git config --global init.defaultBranch main
git config --global core.autocrlf false
# putty.sh asks for PuTTY's server; this sends it to the made-up upstream.
git config --global "url.file://$work/upstream.insteadOf" https://git.tartarus.org/simon/putty.git

git init -q "$work/upstream"
printf 'one\ntwo\nthree\n' > "$work/upstream/a.c"
git -C "$work/upstream" add a.c
git -C "$work/upstream" commit -qm first
first=$(git -C "$work/upstream" rev-parse HEAD)
printf 'one\nTWO\nthree\n' > "$work/upstream/a.c"
git -C "$work/upstream" commit -qam second
second=$(git -C "$work/upstream" rev-parse HEAD)

repo="$work/repo"
git init -q "$repo"
mkdir -p "$repo/packaging" "$repo/vendor/patches" "$repo/vendor/putty"
cp "$script" "$repo/packaging/putty.sh"
echo "$first" > "$repo/vendor/PUTTY_COMMIT"
fits="$repo/vendor/patches/0001-fits.patch"
printf -- '--- a/a.c\n+++ b/a.c\n@@ -1,3 +1,3 @@\n one\n-two\n+patched\n three\n' > "$fits"

failed=0
# expect <0|fail> <what> <command>...
expect() {
  local want=$1 what=$2 got=0
  shift 2
  "$@" > "$work/out" 2>&1 || got=$?
  if { [ "$want" = 0 ] && [ "$got" != 0 ]; } || { [ "$want" = fail ] && [ "$got" = 0 ]; }; then
    echo "FAIL: $what: exited $got, expected $want: $(cat "$work/out")"
    failed=1
  fi
}
# holds <what> <second line of a.c> <commit>
holds() {
  if [ "$(sed -n 2p "$repo/vendor/putty/a.c")" != "$2" ] || [ "$(cat "$repo/vendor/PUTTY_COMMIT")" != "$3" ]; then
    echo "FAIL: $1: vendor/putty or vendor/PUTTY_COMMIT is not what it should be"
    failed=1
  fi
}
putty() { bash "$repo/packaging/putty.sh" "$@"; }

expect 0 "update with a patch that fits" putty update "$first"
holds "update with a patch that fits" patched "$first"
expect 0 "check with a patch that fits" putty check

expect fail "update to a commit the patch doesn't fit" putty update "$second"
holds "update to a commit the patch doesn't fit" patched "$first"

# The tree without the patch, beside a patch that doesn't fit, must not pass as patched.
printf 'one\nTWO\nthree\n' > "$repo/vendor/putty/a.c"
echo "$second" > "$repo/vendor/PUTTY_COMMIT"
expect fail "check with a patch that doesn't fit" putty check
holds "check with a patch that doesn't fit" TWO "$second"

# A vendor/putty that git can't read in full must not pass either.
mv "$fits" "$work/fits"
expect 0 "check with no patches" putty check
if [ "$(id -u)" != 0 ]; then
  mkdir "$repo/vendor/putty/extra"
  echo extra > "$repo/vendor/putty/extra/b.c"
  chmod 000 "$repo/vendor/putty/extra/b.c"
  expect fail "check with a file git can't read" putty check
fi

[ "$failed" = 0 ] && echo "putty.sh check: ok"
exit "$failed"
