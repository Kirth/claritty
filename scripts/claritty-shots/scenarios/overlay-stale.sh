# Nothing stale stays on the screen when only a part of the window is damaged. Every frame has to
# look the same after damaging all of it. (Damage is only used on Wayland, on X11 this is trivial.)
#@size 110x34
. "$HERE/links.sh"
links_setup

full_damage() {
  local socket; socket=$(ls "$XDG_RUNTIME_DIR"/Alacritty-*.sock | head -n1)
  "$bin" msg --socket "$socket" config -w -1 "debug.full_overlay_damage=$1" || fail 'no answer'
}
complete() {
  local name
  # The stripe of a command that just finished glows for a moment.
  sleep_ms 1000
  shot "$1"; name=$(printf '%02d' "$SHOT_NO")-$1
  full_damage true
  shot "$1-full"
  full_damage false
  same "$name" "$(printf '%02d' "$SHOT_NO")-$1-full"
}

run_in_term 'ls missing'
run_in_term 'ls -l'
complete blocks
mouse_move_cell 40 0
complete buttons
mouse_move_cell 60 0
mouse_move_cell 60 1
complete no-buttons
type_text 'x y z'
key BackSpace BackSpace
complete typed
key ctrl+u

find_output README.md 'ls -l'
hover $((COL + 1)) $((ROW + 2))
sleep_ms 700
complete card
right_click_cell $((COL + 1)) $((ROW + 2))
complete menu
key Down
complete menu-second
key Escape
mouse_move_cell 90 30
complete menu-closed

wait_for_input
key ctrl+shift+r
sleep_ms 300
complete palette
type_text 'mis'
sleep_ms 300
complete palette-search
key BackSpace BackSpace BackSpace
sleep_ms 300
key Down
complete palette-selection
key Tab
complete palette-output
key Escape
complete palette-closed

# Lines that scroll take their decorations along.
run_in_term 'seq 60'
complete scrolled
run_in_term 'false'
complete header
scroll 4
complete scrolled-up
resize 90 24
complete resized
start_in_term 'sleep 2.2'
wait_for_prompt
complete timer-over
