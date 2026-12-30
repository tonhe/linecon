#!/bin/sh
# Checks packaging/release-flags.sh, which says whether a new GitHub release is a prerelease
# and whether it takes "Latest". No network and no GitHub: the existing releases are given here.
# Usage: sh tests/update/release_flags_check.sh
set -u
script="$(cd "$(dirname "$0")/../.." && pwd)/packaging/release-flags.sh"
status=0

# expect <tag being released> <existing release tags, space separated> <flags>
expect() {
  if ! got=$(for tag in $2; do echo "$tag"; done | sh "$script" "$1"); then
    echo "FAIL: $1 after [$2]: the script failed" >&2
    status=1
  elif [ "$got" != "$3" ]; then
    echo "FAIL: $1 after [$2]: wanted '$3', got '$got'" >&2
    status=1
  fi
}

# refuse <tag>
refuse() {
  if echo v0.1.0 | sh "$script" "$1" >/dev/null 2>&1; then
    echo "FAIL: '$1' was accepted" >&2
    status=1
  fi
}

# Until there is a stable release, an alpha is published as it always was.
expect v0.0.1-alpha.41 "" ""
expect v0.0.1-alpha.41 "v0.0.1-alpha.40 v0.0.1-alpha.39" ""
# A stable release is always Latest.
expect v0.1.0 "" "--latest"
expect v0.1.0 "v0.0.1-alpha.40" "--latest"
expect v0.1.1 "v0.2.0 v0.1.0" "--latest"
# Once a stable release exists, an alpha is a prerelease and leaves "Latest" alone.
expect v0.1.1-alpha.1 "v0.1.0 v0.0.1-alpha.40" "--prerelease --latest=false"
expect v0.2.0-alpha.1 "v0.1.1-alpha.1 v0.1.0" "--prerelease --latest=false"
# A stable release anywhere in the list counts, and a tag that only looks like one does not.
expect v0.2.0-alpha.2 "v0.2.0-alpha.1 v0.0.1-alpha.40 v0.1.0" "--prerelease --latest=false"
expect v0.0.1-alpha.41 "nightly v1 v1.2 v0.0.1-alpha.40" ""

refuse ""
refuse v0.1
refuse 0.1.0
refuse v0.1.0-
refuse v0.1.0-alpha
refuse nightly

[ "$status" = 0 ] && echo "release flags: ok"
exit "$status"
