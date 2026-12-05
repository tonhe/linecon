#!/bin/sh
# Times typing and tear-off with one window and with six busy ones. No lab needed.
# usage: tests/gui/measure.sh <linecon binary> <folder for results>
set -e
binary=$(realpath "$1"); out=$(realpath "$2")
here=$(dirname "$(realpath "$0")")
docker build -q -t linecon-gui "$here" >/dev/null
docker run --rm --network none -v "$binary":/bin/linecon:ro -v "$out":/out \
  -v "$here/measure.py":/measure.py:ro linecon-gui python3 /measure.py
