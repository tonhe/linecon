#!/bin/sh
# Checks packaging/no-test-feed.sh on made-up files: a program that carries the test feed or
# the test hooks is
# refused, bare or inside a .tar.gz or .zip, and a clean one passes. With a program named as
# the first argument (a real update-test-feed build), checks that it is refused too.
# In each refused case the test build is named last.
set -u
check=$(cd "$(dirname "$0")/../.." && pwd)/packaging/no-test-feed.sh
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
failed=0
expect() {
  want="$1"
  shift
  sh "$check" "$@" 2>"$work/err"
  got=$?
  if [ "$got" != "$want" ]; then
    echo "FAIL: no-test-feed.sh $* exited $got, expected $want: $(cat "$work/err")"
    failed=1
  elif [ "$want" = 1 ] && ! grep -q "$(eval "basename \"\${$#}\"") is a test build" "$work/err"; then
    echo "FAIL: no-test-feed.sh $* did not name the file: $(cat "$work/err")"
    failed=1
  fi
}

mkdir "$work/test" "$work/clean" "$work/hooks"
printf 'ELF\000\001LINECON_TEST_UPDATE''_FEED\000more' > "$work/test/linecon"
printf 'ELF\000\001LINECON_TEST_OWN''_SERVERS_ONLY\000more' > "$work/hooks/linecon"
printf 'ELF\000\001LINECON_RELEASE\000more' > "$work/clean/linecon"
tar -czf "$work/test.tar.gz" -C "$work/test" linecon
tar -czf "$work/clean.tar.gz" -C "$work/clean" linecon
python3 - "$work" <<'PY'
import sys, zipfile
w = sys.argv[1]
for name in ("test", "clean"):
    with zipfile.ZipFile(f"{w}/{name}.zip", "w") as z:
        z.write(f"{w}/{name}/linecon", "linecon0.app/Contents/MacOS/linecon")
PY

expect 1 "$work/test/linecon"
expect 1 "$work/hooks/linecon"
expect 1 "$work/test.tar.gz"
expect 1 "$work/test.zip"
expect 0 "$work/clean/linecon"
expect 0 "$work/clean.tar.gz"
expect 0 "$work/clean.zip"
expect 1 "$work/clean/linecon" "$work/test.zip"
expect 2 "$work/missing"
expect 2
if [ "$#" -gt 0 ]; then
  expect 1 "$1"
fi
[ "$failed" = 0 ] && echo "no-test-feed check: ok"
exit "$failed"
