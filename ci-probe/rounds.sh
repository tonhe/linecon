# The first tests of the full run, started the same way again and again, one run at a time with
# three test threads. Stops at the first run where a stuck drive test is late, and keeps every
# thread's stack and the open files from that moment.
bin=$1; out=$2; minutes=$3
mkdir -p "$out"
cd crates/linecon || exit 2
known=a_stuck_known_hosts_file_does_not_hold_up_the_window
place=a_stuck_place_file_is_not_left_to_the_window
end=$(( $(date +%s) + minutes * 60 ))
round=0
while [ "$(date +%s)" -lt "$end" ]; do
  round=$((round + 1))
  log=$out/round.log
  run=$bin
  # Every other round starts from a new copy, as a program just built does.
  if [ $((round % 2)) = 0 ]; then
    run=$out/fresh
    rm -f "$run"
    cp -c "$bin" "$run" 2>/dev/null || cp "$bin" "$run"
  fi
  "$run" --test-threads=3 app::agent app::imported_passwords app::inspector app::logins app::menus app::startup > "$log" 2>&1 &
  pid=$!
  late=yes
  for _ in $(seq 1 ${LATE:-60}); do
    if grep -q "$known \.\.\. " "$log" && grep -q "$place \.\.\. " "$log"; then late=no; break; fi
    kill -0 $pid 2>/dev/null || { late=no; break; }
    sleep 0.25
  done
  if [ $late = yes ]; then
    echo "round $round: a stuck drive test is late"
    sample $pid 3 -file "$out/stacks.txt" > /dev/null 2>&1
    lsof -p $pid > "$out/open-files.txt" 2>&1
    ps -M -p $pid > "$out/threads.txt" 2>&1
    wait $pid
    echo "exit $?"
    echo "--- log"; cat "$log"
    echo "--- threads"; cat "$out/threads.txt"
    echo "--- open files"; cat "$out/open-files.txt"
    echo "--- stacks"; cat "$out/stacks.txt"
    exit 1
  fi
  wait $pid
  code=$?
  if [ $code != 0 ]; then echo "round $round: exit $code"; cat "$log"; exit 1; fi
done
echo "$round rounds, none late, all passed"
