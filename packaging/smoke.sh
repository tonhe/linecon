#!/bin/bash
# Proves the real window opens on this runner, and photographs it where possible.
set -u
# Usage: smoke.sh [binary], the release build by default.
case "$(uname -s)" in
  MINGW*|MSYS*|CYGWIN*) binary=${1:-target/release/linecon.exe} ;;
  *) binary=${1:-target/release/linecon} ;;
esac
rm -f smoke.txt smoke.txt.progress smoke-sample.txt
case "$(uname -s)" in
  MINGW*|MSYS*|CYGWIN*)
    product=$(powershell -NoProfile -Command "(Get-Item '$binary').VersionInfo.ProductName" | tr -d '\r')
    echo "product name: $product"
    [ "$product" = linecon0 ] || { echo "the executable has lost its version details"; exit 1; }
    ;;
esac
export LINECON_SMOKE_FRAMES=300
# A test build would write this and exit before its window; a release build ignores it.
start_report="$PWD/smoke-start-report.txt"
rm -f "$start_report"
export LINECON_TEST_START_REPORT="$start_report"
if [ "$(uname -s)" = Linux ]; then
  Xvfb :99 -screen 0 1280x800x24 >/dev/null 2>&1 &
  export DISPLAY=:99 LIBGL_ALWAYS_SOFTWARE=1
  # A busy runner can take a while to bring the display up.
  for _ in $(seq 1 30); do
    [ -e /tmp/.X11-unix/X99 ] && break
    sleep 0.5
  done
fi
"$binary" --smoke-test smoke.txt &
app=$!
for _ in $(seq 1 90); do
  sleep 1
  case "$(uname -s)" in
    MINGW*|MSYS*|CYGWIN*)
      if [ ! -e smoke-screen.png ] && [ "$_" != 0 ]; then :; fi ;;
  esac
  [ -s smoke.txt ] && break
  kill -0 "$app" 2>/dev/null || break
  if [ "${shot:-0}" = 0 ] && [ "$SECONDS" -ge 6 ]; then
    shot=1
    case "$(uname -s)" in
      MINGW*|MSYS*|CYGWIN*)
        powershell -NoProfile -Command "Add-Type -AssemblyName System.Windows.Forms,System.Drawing; \$b=[System.Windows.Forms.Screen]::PrimaryScreen.Bounds; \$i=New-Object System.Drawing.Bitmap \$b.Width,\$b.Height; [System.Drawing.Graphics]::FromImage(\$i).CopyFromScreen(\$b.Location,[System.Drawing.Point]::Empty,\$b.Size); \$i.Save('smoke-screen.png')" || true ;;
      Darwin) screencapture -x smoke-screen.png || true ;;
    esac
  fi
done
if [ ! -s smoke.txt ] && kill -0 "$app" 2>/dev/null; then
  # Still running with no result: say where it was before it is killed.
  echo "--- smoke timed out; the app was still running"
  echo "progress: $(cat smoke.txt.progress 2>/dev/null || echo 'none written')"
  case "$(uname -s)" in
    Darwin)
      # Where the main thread is stuck, if it is.
      sample "$app" 3 -file smoke-sample.txt >/dev/null 2>&1 || true
      [ -s smoke-sample.txt ] && sed -n '/Call graph:/,/Total number in stack/p' smoke-sample.txt | head -60 ;;
    Linux)
      command -v gdb >/dev/null 2>&1 && gdb -p "$app" -batch -ex "thread apply all bt 12" 2>/dev/null | head -80 ;;
  esac
fi
kill "$app" 2>/dev/null
wait "$app" 2>/dev/null
echo "--- smoke result"
cat smoke.txt 2>/dev/null || echo "no result: the window never finished opening (last progress: $(cat smoke.txt.progress 2>/dev/null || echo none))"
if [ -e "$start_report" ]; then
  echo "this build wrote a test start report: it is a test build and must not ship"
  exit 1
fi
grep -q "^window opened" smoke.txt 2>/dev/null
