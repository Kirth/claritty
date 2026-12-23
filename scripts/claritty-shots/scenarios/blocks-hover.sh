# Buttons on a hovered command, and copying the last output.
. "$HERE/blocks-lib.sh"
blocks_start

# Move onto a button, in cells from the right edge: 33 is "Copy output" and 12
# "Re-run", next to the chips "ok" and a duration.
button() { mouse_move_cell $(( GRID_COLS - $1 )) "$2"; }

# Paste the clipboard into a file and compare it.
clipboard_is() {
  start_in_term "clear; cat > ../pasted"
  sleep_ms 200
  key ctrl+shift+v Return ctrl+d
  wait_for_prompt
  printf '%s\n' "$1" | cmp - "$STATE/home/pasted" || fail "the clipboard holds something else"
}

run_in_term "echo one; echo two"
run_in_term "ls missing"
shot before                            # 01
mouse_move_cell 40 0
shot hover-ok                          # 02
mouse_move_cell 40 3
shot hover-failed                      # 03
mouse_move_cell 40 10
shot no-hover                          # 04
same 01-before 04-no-hover

# No buttons while selecting.
mouse_move_cell 2 5
mouse_down
mouse_move_cell 30 3
shot selecting                         # 05
mouse_up
click_cell 40 10

mouse_move_cell 40 0
sleep_ms 100
button 33 0
shot hover-button                      # 06
mouse_down
mouse_up
shot copied                            # 07
sleep_ms 1600
shot copied-over                       # 08
same 06-hover-button 08-copied-over

# Re-run types the command without running it.
button 12 0
shot hover-rerun                       # 09
mouse_down
mouse_up
mouse_move_cell 40 10
shot rerun                             # 10
key ctrl+u

clipboard_is "$(printf 'one\ntwo')"

run_in_term "clear"
run_in_term "echo three; echo four"
key ctrl+shift+y
shot copied-last                       # 11
clipboard_is "$(printf 'three\nfour')"

# The wheel scrolls the terminal, also on a button.
run_in_term "clear; seq 40"
run_in_term "echo below"
run_in_term "seq 10"
mouse_move_cell 40 $(( GRID_LINES - 14 ))
sleep_ms 100
shot row                               # 12
button 33 $(( GRID_LINES - 14 ))
sleep_ms 100
scroll 2
shot scrolled-on-button                # 13
