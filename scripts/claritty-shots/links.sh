# Helpers for the links-* scenarios, sourced by them.

# Start on an empty screen with shell integration, in ~/demo with some extra files.
links_setup() {
  mkdir -p "$demo/my files" "$demo/docs/img"
  printf 'x\n' > "$demo/my files/it's here.txt"
  printf 'x\n' > "$demo/Meeting Notes.txt"
  find "$demo" -exec touch -h -d '2026-01-02 03:04:05' {} +
  # Harmless if the harness loaded it already.
  run_in_term "source '$HERE/../../extra/shell-integration/claritty.bash'"
  # Long enough prompts and paths make lines hard to predict.
  run_in_term "PS1=\${PS1/'\\w'/'\\W'}"
  run_in_term 'clear'
}

# hold MOD COMMAND...: run a helper with a modifier key held.
hold() {
  local mod=$1; shift
  log "hold $mod"
  if [ "$BACKEND" = x11 ]; then
    xdotool keydown "$mod"
    "$@"
    xdotool keyup "$mod"
  else
    wtype -M "$mod" -s 1500 -m "$mod" &
    sleep 0.3
    "$@"
    wait $!
  fi
}

# Hovering needs a moment: the path is looked up in the background. It also keeps clicks far
# enough apart to not be double clicks.
hover() { mouse_move_cell "$1" "$2"; sleep_ms 450; }
click_link() { hover "$1" "$2"; be_button_down 1; be_button_up 1; }
double_click_link() { hover "$1" "$2"; double_click_cell "$1" "$2"; }
open_menu() { hover "$1" "$2"; be_button_down 3; be_button_up 3; }

# insert_link COL LINE: put the path of a file at the prompt, with its menu.
insert_link() { open_menu "$1" "$2"; sleep_ms 200; key i; }

# find_output TEXT COMMAND: column at which TEXT starts in the first line of output containing it.
# Sets COL and ROW, the line within the output.
find_output() {
  local text=$1 line
  line=$(cd "$demo" && TZ=UTC LC_ALL=C.UTF-8 QUOTING_STYLE=shell-escape bash -c "$2" | grep -nF -- "$text" | head -n1)
  [ -n "$line" ] || fail "no '$text' in the output of $2"
  ROW=${line%%:*}; line=${line#*:}; line=${line%%"$text"*}; COL=${#line}
}

same() { "$HERE/compare" "$OUT_DIR/$1.png" "$OUT_DIR/$2.png" || fail "$1 and $2 differ"; }
differ() { ! "$HERE/compare" "$OUT_DIR/$1.png" "$OUT_DIR/$2.png" >/dev/null || fail "$1 and $2 are the same"; }

# Prompts seen by the shell stay the same while nothing is run.
nothing_ran() { [ "$(prompt_count)" = "$PROMPTS_SEEN" ] || fail 'a command ran'; }

# pasted TEXT [N]: wait until the shell showed TEXT at its prompt N times. Unlike wait_for_text
# this finds it when readline wrapped or highlighted it.
pasted() { wait_until "'$1' at the prompt (x${2:-1})" _pasted "$1" "${2:-1}"; }
_pasted() {
  local text; text=$(tr -d ' ' <<< "$1")
  [ "$(sed 's/\x1b\[[0-9;?]*[a-zA-Z]//g' "$STATE/alacritty.recording" | tr -d ' \r\n' | grep -aoF -- "$text" | wc -l)" -ge "$2" ]
}

# ran COMMAND: wait for the prompt after a command that nobody pressed Return for, and check that it
# is in the history.
ran() {
  wait_for_prompt
  wait_for_input
  sleep_ms 300   # the recorder commits in batches
  history_expect 'any(.[]; .command == $command)' --arg command "$1"
}

# cwd_is DIRECTORY: ask the shell.
cwd_is() {
  run_in_term 'pwd > "$HOME/cwd"'
  [ "$(cat "$HOME_DIR/cwd")" = "$1" ] || fail "the shell is in $(cat "$HOME_DIR/cwd"), not in $1"
}
