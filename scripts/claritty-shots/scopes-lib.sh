# Helpers for the scopes-* scenarios, sourced by them.

. "$HERE/links.sh"

run() { wait_for_input; run_in_term "$1"; }

# Pixels by which the rows of a shell in DEPTH others are moved, with the default of 0.75 columns.
indent_px() { echo $(( ($1 * CELL_W * 3 + 2) / 4 )); }

# on_row DEPTH COL LINE: move the pointer to the centre of a cell on such a row.
on_row() {
  local xy x y
  xy=$(cell_px "$2" "$3") || exit 1
  read -r x y <<< "$xy"
  log "on_row $1 $2 $3"
  be_mouse_move $((x + $(indent_px "$1"))) "$y"
}
press_left() { be_button_down 1; be_button_up 1; }

# A shell in a shell in a shell, and out again.
scopes_indent_scenario() {
  local shell=$1
  links_files
  [ "$shell" != bash ] || cp "$HERE/shell/bashrc" "$HOME_DIR/.bashrc"
  run 'clear'
  run 'ls docs'
  run "$shell"
  run 'ls'
  run 'ls missing'
  shot one-level                         # 01
  run "$shell"
  run 'ls docs'
  run "printf '\\e[41mred to the edge\\e[K\\e[m\\n\\e[4munderlined\\e[m 日本\\n'"
  wait_for_input
  type_text 'echo typed'
  shot two-levels                        # 02
  key ctrl+u

  # Full-screen programs have the whole width.
  start_in_term "printf '\\e[?1049h\\e[HALT%s\\n' SCREEN; cat -v; printf '\\e[?1049l'"
  wait_for_text ALTSCREEN
  shot alternate-screen                  # 03
  key ctrl+d
  wait_for_prompt
  wait_for_input
  shot back                              # 04

  # A row filled to the last column, and one that wraps.
  run "printf '%0${GRID_COLS}d\\n' 7; printf 'long-%.0s' {1..25}; echo"
  shot full-row                          # 05
  run 'exit'
  run 'ls docs'
  wait_for_input
  shot left-one                          # 06
}

# The mouse on indented rows. Leaves the shell one level deep.
scopes_mouse_scenario() {
  run 'clear'
  run 'echo docs one two'                # rows 1 and 2, at level 1, below a context row
  run "$1"                               # row 3, then a context row
  run 'echo docs one two'                # rows 5 and 6, at level 2
  wait_for_input
  mouse_move_cell 90 20
  sleep_ms 300
  shot before                            # 07

  on_row 2 1 6; sleep_ms 450
  shot link-hovered                      # 08
  differ 07-before 08-link-hovered
  be_button_down 3; be_button_up 3
  sleep_ms 300
  shot link-menu                         # 09
  key Escape

  # From `one` at level 1 to `one` at level 2, across the rows in between.
  on_row 1 5 2; be_button_down 1; on_row 2 7 6; be_button_up 1
  mouse_move_cell 90 20
  sleep_ms 300
  shot selection                         # 10

  # A word is what is selected where it is seen.
  on_row 2 10 6; sleep_ms 450; press_left; press_left
  mouse_move_cell 90 20
  sleep_ms 300
  shot word                              # 11
  key ctrl+shift+c; sleep_ms 100
  wait_for_input
  PROMPTS_SEEN=$(prompt_count)
  type_text 'echo '; key ctrl+shift+v; sleep_ms 200; key Return
  ran 'echo two'

  # Scrolling moves rows of all levels through the window.
  run 'seq 40'
  mouse_move_cell 50 15
  scroll 8
  shot scrolled                          # 12
  scroll -4
  shot scrolled-less                     # 13
  scroll -4
  sleep_ms 300
  key ctrl+shift+space
  key k k k l l
  shot vi-mode                           # 14
  key ctrl+shift+space
}

# The configuration is changed while the terminal runs, from a shell in it.
scopes_reload_scenario() {
  local indent columns
  for indent in 0.0:103 2.0:95 0.75:100; do
    columns=${indent#*:} indent=${indent%:*}
    run "'$bin' msg config scopes.indent=$indent"
    sleep_ms 500
    run 'tput cols > "$HOME/columns"'
    [ "$(cat "$HOME_DIR/columns")" = "$columns" ] \
      || fail "$(cat "$HOME_DIR/columns") columns with an indent of $indent, not $columns"
    wait_for_input
    shot "indent-$indent"                # 15 to 17
  done
}

# Below the grid nothing is indented: the button that closes a message is where it looks to be, even
# if the last row is as far to the right as rows get. Opens two more shells.
scopes_message_scenario() {
  local columns lines
  run "$1"
  run "$1"
  run 'stty size > "$HOME/size"'
  read -r lines columns < "$HOME_DIR/size"
  [ "$lines" = "$GRID_LINES" ] || fail "$lines lines without a message, not $GRID_LINES"
  run "'$bin' msg config 'scopes.indent=\"abc\"'"
  sleep_ms 500
  run 'stty size > "$HOME/size"'
  read -r lines columns < "$HOME_DIR/size"
  [ "$lines" -lt "$GRID_LINES" ] || fail 'there is no message'
  wait_for_input
  shot message                           # 18
  click_cell $((columns - 2)) "$lines"
  sleep_ms 500
  run 'stty size > "$HOME/size"'
  read -r lines columns < "$HOME_DIR/size"
  [ "$lines" = "$GRID_LINES" ] || fail 'the message is still there after a click on its button'
  wait_for_input
  shot message-closed                    # 19
}
