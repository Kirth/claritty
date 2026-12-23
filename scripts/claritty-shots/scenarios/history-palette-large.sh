# The history palette on a large generated history: speed, paging, mouse, idling.
# CLARITTY_SHOTS_ROWS=200000 for the full size, which takes a while to generate.
#@size 130x40
#@option debug.log_level="Debug"
rows=${CLARITTY_SHOTS_ROWS:-20000}
fixture=$REPO/target/release/examples/history_fixture
(cd "$REPO" && cargo build -q --release -p claritty_store --example history_fixture) \
  || fail "cannot build the history fixture"
db=$HOME_DIR/.local/state/claritty/history.db
"$fixture" "$db" "$rows" "$demo" || fail "cannot generate the history"
log "queries on $rows rows:"
"$fixture" --time "$db" "$demo" >&2

wait_for_input
key ctrl+shift+r
shot open                              # 01

# Nothing is drawn while nothing happens.
ticks() { awk '{ print $14 + $15 }' "/proc/$ALACRITTY_PID/stat"; }
before=$(ticks)
sleep 2
idle=$(( $(ticks) - before ))
log "CPU ticks in 2 s with the palette open: $idle"
[ "$idle" -le 4 ] || fail "the idle palette uses the CPU"

type_text 'cargo test'
shot query                             # 02
mouse_move_cell 40 12
shot hover                             # 03
click_cell 40 12
shot clicked                           # 04
scroll -20
shot wheel                             # 05
key End
sleep_ms 200
key End
sleep_ms 200
key End
shot end-three-times                   # 06
key Home Page_Down
shot page-down                         # 07
key alt+d alt+e alt+b alt+h alt+t alt+t
shot all-filters                       # 08
key Escape

# Double click pastes.
key ctrl+shift+r
sleep_ms 300
mouse_move_cell 40 10
mouse_down; mouse_up; mouse_down; mouse_up
shot double-click                      # 09
key ctrl+u
grep -a 'History search:\|History palette:' "$STATE/alacritty.log" >&2
close_terminal
