# Many rounds of the stuck drive tests, several at a time on a busy machine.
bin=$1; name=$2; rounds=$3
mkdir -p "$RUNNER_TEMP/$name"
cd crates/linecon
for hand in 1 2 3 4 5 6; do
  ( for i in $(seq 1 "$rounds"); do
      "$bin" startup::tests::stuck > "$RUNNER_TEMP/$name/$hand-$i.log" 2>&1 || true
    done ) &
done
wait
cd "$RUNNER_TEMP/$name"
echo "$name: $(ls | wc -l) runs, $(grep -l 'test result: ok. 5 passed' * | wc -l) passed"
grep -h '^test .*FAILED' * | sort | uniq -c
grep -h -A1 'panicked at' * | grep -v '^--' | sed 's/([0-9]*)//' | sort | uniq -c
true
