# A database without an index over the output gets one in the background, while it is in use.
# CLARITTY_SHOTS_MIGRATE_ROWS for more or fewer commands.
#@size 120x36
#@option debug.log_level="Debug"
rows=${CLARITTY_SHOTS_MIGRATE_ROWS:-40000}
fixture=$REPO/target/release/examples/history_fixture
(cd "$REPO" && cargo build -q --release -p claritty_store --example history_fixture) \
  || fail "cannot build the history fixture"
db=$HOME_DIR/.local/state/claritty/history.db

# Replace the database while the terminal is not running.
close_terminal
rm -f "$db" "$db"-*
"$fixture" --old "$db" "$rows" "$demo" || fail "cannot generate the history"

# Percentages the palette was told, in order.
progress() { grep -ao 'Indexing { percent: [0-9]*' "$STATE/alacritty.log" | grep -o '[0-9]*$'; }
_progress_over() { [ "$(progress | tail -n1)" -gt "$1" ] 2>/dev/null; }
_indexed() { grep -aq 'History is cleaned up and indexed' "$STATE/alacritty.log"; }
_all_found() { grep -a 'results, note' "$STATE/alacritty.log" | tail -n1 | grep -q 'note None'; }

# It can be searched right away.
start_terminal
wait_for_input
key ctrl+shift+r
type_text 'dir:* out:panicked'
wait_until "a note about the progress" _progress_over -1
shot indexing                          # 01
wait_until "some progress" _progress_over 5
key Escape
close_terminal

# The next start goes on where this one stopped.
! _indexed || fail "the index was complete before the terminal was closed"
stopped=$(progress | tail -n1)
log "stopped at $stopped%"
mv "$STATE/alacritty.log" "$STATE/first.log"
start_terminal
wait_for_input
key ctrl+shift+r
type_text 'dir:* out:panicked'
wait_until "a note about the progress" _progress_over -1
resumed=$(progress | head -n1)
log "resumed at $resumed%"
[ "$resumed" -ge "$stopped" ] || fail "indexing started over"
shot resumed                           # 02

# The open palette notices the end.
TIMEOUT=120 wait_until "the index" _indexed
wait_until "all results" _all_found
shot indexed                           # 03

# The index and the outputs agree.
indexed=$(claritty_history --json --limit 0 'out:"panicked at src"' | jq -s length)
stored=$(claritty_history --json --limit 0 | jq -r .id | wc -l)
log "$indexed of $stored commands panicked"
[ "$stored" -ge "$rows" ] && [ "$indexed" -gt 100 ] || fail "commands are missing"
key Escape
close_terminal
