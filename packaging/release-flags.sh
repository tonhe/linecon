#!/bin/sh
# Says how to publish a GitHub release. Usage: release-flags.sh <tag> < existing-release-tags
# Reads the tags of the published releases, one per line, and prints the flags for the new one:
#   a stable tag (v1.2.3) is always Latest;
#   a prerelease tag (v1.2.3-alpha.4), once a stable release exists, is marked as a
#   prerelease and leaves "Latest" alone;
#   until then it is published with no flags.
# A stable build's update check skips releases marked as prereleases.
set -eu
tag="${1:-}"
if printf '%s\n' "$tag" | grep -q -x 'v[0-9]*\.[0-9]*\.[0-9]*'; then
  echo "--latest"
  exit 0
fi
if ! printf '%s\n' "$tag" | grep -q -x 'v[0-9]*\.[0-9]*\.[0-9]*-[a-z][a-z]*\.[0-9][0-9]*'; then
  echo "release-flags: '$tag' is not a release tag" >&2
  exit 1
fi
if grep -q -x 'v[0-9][0-9]*\.[0-9][0-9]*\.[0-9][0-9]*'; then
  echo "--prerelease --latest=false"
else
  echo ""
fi
