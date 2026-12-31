#!/bin/sh
# Refuses any program built with the update-test-feed feature, which lets an update come from
# a feed and key named in the environment, or with the engine's test-hooks feature, which can
# stop it from connecting. Usage: no-test-feed.sh <file>...
# Each file is a program, or a .tar.gz or .zip holding programs. Exits 1 naming each file that
# carries either feature, and 2 if a file cannot be read.
set -u
if [ "$#" = 0 ]; then
  echo "usage: no-test-feed.sh <file>..." >&2
  exit 2
fi
# Split so this script does not match itself.
feed="LINECON_TEST_UPDATE""_FEED"
hooks="LINECON_TEST_OWN""_SERVERS_ONLY"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
status=0
for file in "$@"; do
  rm -rf "$work/open"
  mkdir "$work/open"
  case "$file" in
    *.tar.gz | *.tgz) tar -xzf "$file" -C "$work/open" && where="$work/open" ;;
    *.zip) unzip -q "$file" -d "$work/open" && where="$work/open" ;;
    *) [ -f "$file" ] && where="$file" ;;
  esac
  if [ "$?" != 0 ]; then
    echo "no-test-feed: cannot read $file" >&2
    status=2
    continue
  fi
  grep -r -q -a -F -e "$feed" -e "$hooks" "$where"
  case "$?" in
    0)
      echo "no-test-feed: $file is a test build (update-test-feed or test-hooks); it must not ship" >&2
      [ "$status" = 2 ] || status=1
      ;;
    1) ;;
    *)
      echo "no-test-feed: cannot read $file" >&2
      status=2
      ;;
  esac
done
exit "$status"
