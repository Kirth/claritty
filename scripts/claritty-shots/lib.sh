# Helpers shared by the harness and the scenarios. Sourced by `run`; the
# backend files (x11.sh, wayland.sh) provide the display-specific `be_*`
# functions used here.
#
# Coordinates in the public helpers are terminal cells (0-based column and
# line, line 0 is the top visible line); they are turned into pixels from the
# window geometry, the configured grid size and the padding.

# Per-wait timeout in seconds; a scenario can raise it for slow commands.
: "${TIMEOUT:=20}"

log() { printf '[%6.2fs] %s\n' "$(elapsed)" "$*" >&2; }
elapsed() { echo "$(( $(date +%s%N) - START_NS ))" | awk '{ printf "%.2f", $1 / 1e9 }'; }

# Abort the scenario with a message; `run` prints the Alacritty log after it.
fail() {
  printf '\nFAIL [%s/%s]: %s\n' "$BACKEND" "$SCENARIO" "$*" >&2
  exit 1
}

# wait_until <what> <command...>: poll a condition every 20ms until TIMEOUT.
wait_until() {
  local what=$1; shift
  local deadline=$(( $(date +%s) + TIMEOUT ))
  until "$@"; do
    alacritty_alive || fail "Alacritty exited while waiting for $what"
    [ "$(date +%s)" -lt "$deadline" ] || fail "timed out after ${TIMEOUT}s waiting for $what"
    sleep 0.02
  done
}

alacritty_alive() { [ -z "${ALACRITTY_PID:-}" ] || kill -0 "$ALACRITTY_PID" 2>/dev/null; }

# ---------------------------------------------------------------- geometry

# Refresh WIN_X WIN_Y WIN_W WIN_H and the cell size from the live window.
# The window is exactly GRID_COLS*cell + 2*padding wide (dynamic_padding is off),
# so the cell size follows from the window size. The status bar has BAR_LINES rows.
update_geometry() {
  read -r WIN_X WIN_Y WIN_W WIN_H < <(be_window_geometry) || fail "cannot read window geometry"
  CELL_W=$(( (WIN_W - 2 * PAD_X) / GRID_COLS ))
  CELL_H=$(( (WIN_H - 2 * PAD_Y) / (GRID_LINES + BAR_LINES) ))
  [ "$CELL_W" -gt 0 ] && [ "$CELL_H" -gt 0 ] || fail "bad geometry ${WIN_W}x${WIN_H}"
}

# Absolute screen pixel at the centre of a cell.
cell_px() {
  local col=$1 line=$2
  [ "$col" -ge 0 ] && [ "$col" -lt "$GRID_COLS" ] && [ "$line" -ge 0 ] && [ "$line" -lt "$GRID_LINES" ] \
    || fail "cell $col,$line is outside the ${GRID_COLS}x${GRID_LINES} grid"
  echo "$(( WIN_X + PAD_X + col * CELL_W + CELL_W / 2 )) $(( WIN_Y + PAD_Y + (line + BAR_LINES * BAR_TOP) * CELL_H + CELL_H / 2 ))"
}

# --------------------------------------------------------------- the shell

prompt_count() { [ -f "$STATE/prompts" ] && wc -l < "$STATE/prompts" || echo 0; }

# Number of times TEXT occurs in everything the shell wrote to the terminal so
# far (Alacritty's --ref-test recording of the raw PTY output). Note that this
# includes the echo of typed input.
text_count() { grep -aoF -- "$1" "$STATE/alacritty.recording" 2>/dev/null | wc -l; }

# wait_for_prompt [n]: wait until the shell has shown its n-th prompt
# (default: one more than when the last command was started).
wait_for_prompt() {
  local want=${1:-$((PROMPTS_SEEN + 1))}
  wait_until "prompt #$want" _prompt_at_least "$want"
  PROMPTS_SEEN=$(prompt_count)
}
_prompt_at_least() { [ "$(prompt_count)" -ge "$1" ]; }

# wait_for_text TEXT [n]: wait until TEXT has been written to the terminal at
# least n times (default 1). Remember typed commands are echoed: to wait for
# output, pick a sentinel that the command line itself does not contain
# (e.g. `echo DO''NE` prints DONE, but its echo does not contain it).
wait_for_text() {
  local text=$1 n=${2:-1}
  wait_until "text '$text' (x$n)" _text_at_least "$text" "$n"
}
_text_at_least() { [ "$(text_count "$1")" -ge "$2" ]; }

# --------------------------------------------------------------- input

# type_text TEXT: type literally, without pressing Return.
type_text() { log "type_text $1"; be_type "$1"; }

# key COMBO...: press key combinations, xdotool syntax: Return, Escape,
# ctrl+shift+Up, shift+Page_Up, ctrl+c, F1 ... Several combos in one call
# are pressed one after the other.
key() { local k; for k in "$@"; do log "key $k"; be_key "$k"; done; }

# run_in_term 'COMMAND': type a command line, press Return and wait until the
# shell shows its next prompt (so the command has finished).
run_in_term() {
  PROMPTS_SEEN=$(prompt_count)
  log "run_in_term $1"
  be_type "$1"
  be_key Return
  wait_for_prompt
}

# start_in_term 'COMMAND': like run_in_term but does not wait for the command
# to finish (for full-screen or long-running programs); use wait_for_text.
start_in_term() {
  PROMPTS_SEEN=$(prompt_count)
  log "start_in_term $1"
  be_type "$1"
  be_key Return
}

# mouse_move_cell COL LINE: move the pointer to the centre of a cell.
mouse_move_cell() {
  log "mouse_move_cell $1 $2"
  local xy; xy=$(cell_px "$1" "$2") || exit 1
  be_mouse_move $xy
}

# click_cell COL LINE [BUTTON]: move there and click (1 left, 2 middle, 3 right).
click_cell() {
  mouse_move_cell "$1" "$2"
  log "click button ${3:-1}"
  be_button_down "${3:-1}"
  be_button_up "${3:-1}"
}

# right_click_cell COL LINE and double_click_cell COL LINE (left button). The presses of a double
# click have to be less than 400ms apart, and as far from any click before it.
right_click_cell() { click_cell "$1" "$2" 3; }
double_click_cell() {
  mouse_move_cell "$1" "$2"
  log "double click"
  be_button_down 1; be_button_up 1
  be_button_down 1; be_button_up 1
}

# drag_cells COL1 LINE1 COL2 LINE2 [BUTTON]: press at one cell, move, release.
drag_cells() {
  mouse_move_cell "$1" "$2"
  be_button_down "${5:-1}"
  mouse_move_cell "$3" "$4"
  be_button_up "${5:-1}"
}

# mouse_down [BUTTON] / mouse_up [BUTTON]: press or release at the pointer.
mouse_down() { log "mouse_down ${1:-1}"; be_button_down "${1:-1}"; }
mouse_up() { log "mouse_up ${1:-1}"; be_button_up "${1:-1}"; }

# scroll N: N wheel notches at the pointer; positive scrolls up (back into
# history), negative down. Move the pointer over the window first.
scroll() { log "scroll $1"; be_scroll "$1"; }

# resize COLS LINES: resize the window to a grid size and wait for it.
resize() {
  local cols=$1 lines=$2
  local width=$(( cols * CELL_W + 2 * PAD_X )) height=$(( (lines + BAR_LINES) * CELL_H + 2 * PAD_Y ))
  log "resize $cols $lines"
  be_resize "$width" "$height"
  GRID_COLS=$cols GRID_LINES=$lines
  wait_until "window size ${cols}x${lines}" _window_is "$width" "$height"
  update_geometry
}
_window_is() { local x y w h; read -r x y w h < <(be_window_geometry); [ "$w" = "$1" ] && [ "$h" = "$2" ]; }

# --------------------------------------------------------------- screenshots

# shot NAME: wait for the frame to settle and save <nn>-NAME.png.
#
# This is the one place where the harness waits on time: after SETTLE seconds
# it captures the window until two consecutive captures are identical, so a
# shot is never taken in the middle of a redraw.
SETTLE=${SETTLE:-0.15}
shot() {
  local name=$1 a=$STATE/cap-a.ppm b=$STATE/cap-b.ppm tries=0
  SHOT_NO=$((SHOT_NO + 1))
  local file; file=$(printf '%s/%02d-%s.png' "$OUT_DIR" "$SHOT_NO" "$name")
  sleep "$SETTLE"
  be_capture "$a" || fail "capture failed"
  while :; do
    sleep 0.1
    be_capture "$b" || fail "capture failed"
    cmp -s "$a" "$b" && break
    mv "$b" "$a"
    tries=$((tries + 1))
    [ "$tries" -lt 50 ] || fail "frame did not settle for shot $name"
  done
  # No date/time chunks so the same pixels give the same bytes.
  magick "$a" -strip -define png:exclude-chunks=date,time "$file" || fail "cannot write $file"
  check_not_blank "$file"
  log "shot $file"
}

# A frame that is a single colour means the renderer is not drawing.
check_not_blank() {
  local colors; colors=$(magick "$1" -format '%k' info:)
  [ "$colors" -gt 1 ] || fail "screenshot $1 is a single colour (blank frame)"
}

# sleep_ms N: an explicit pause, for things that have no observable condition
# (e.g. a hover effect after mouse motion). Prefer the wait_* helpers.
sleep_ms() { sleep "$(awk "BEGIN { print $1 / 1000 }")"; }

# ----------------------------------------------------------- command history

# Used by the history*.sh scenarios, which check the database besides taking shots.
#
# Wait until the shell accepts input at its current prompt: PROMPT_COMMAND (which
# wait_for_prompt watches) runs before the prompt is printed. Needs the shell
# integration, whose `OSC 133;B` ends the prompt.
wait_for_input() { wait_for_text $'\e]133;B' "$(prompt_count)"; }

# End the shell and wait for the terminal to exit, which writes out the history.
close_terminal() {
  log "close_terminal"
  wait_for_input
  be_type 'exit'
  be_key Return
  local deadline=$(( $(date +%s) + TIMEOUT ))
  while kill -0 "$ALACRITTY_PID" 2>/dev/null; do
    [ "$(date +%s)" -lt "$deadline" ] || fail "the terminal did not exit"
    sleep 0.02
  done
  wait "$ALACRITTY_PID" || fail "the terminal exited with status $?"
  ALACRITTY_PID=
}

# `alacritty history` on the private database of this run.
claritty_history() { env -i HOME="$HOME_DIR" "$bin" history "$@"; }

# history_expect FILTER [JQ_ARGS...]: the jq filter must hold for the array of
# all recorded commands, oldest first.
history_expect() {
  local filter=$1; shift
  claritty_history --json --limit 0 | jq -se "$@" "sort_by(.id) | $filter" >/dev/null \
    || fail "history check failed: $filter"
}
