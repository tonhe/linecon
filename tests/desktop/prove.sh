#!/usr/bin/env bash
# Draft-only: proves a desktop script fails readably, then that two runs in a row pass.
# usage: prove.sh <step to break> <python> <script> <binary> <screenshot>
set -u
step=$1; shift
shot=${@: -1}
rm -f "$shot"
out=$(LINECON_DESKTOP_BREAK="$step" "$@" 2>&1); rc=$?
echo "$out"
echo "broken run exit $rc"
[ "$rc" = 1 ] || { echo "PROVE FAIL: expected exit 1"; exit 1; }
grep -qF "FAIL $step:" <<<"$out" || { echo "PROVE FAIL: the step is not named"; exit 1; }
[ -s "$shot" ] || { echo "PROVE FAIL: no screenshot"; exit 1; }
echo "PROVE OK: exit 1, step named, screenshot $(wc -c <"$shot") bytes"
start=$(date +%s)
LINECON_DESKTOP_REPEAT=2 "$@"; rc=$?
echo "repeat=2 exit $rc in $(( $(date +%s) - start )) s"
exit $rc
