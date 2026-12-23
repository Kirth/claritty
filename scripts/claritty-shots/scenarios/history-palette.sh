# The history search palette on commands recorded in this terminal.
#@size 110x34
#@option debug.log_level="Debug"
run() { wait_for_input; run_in_term "$1"; }

# Whether the screen looks the same in two shots.
same() {
  "$HERE/compare" "$OUT_DIR/$1.png" "$OUT_DIR/$2.png" || fail "$1 and $2 differ"
}

other=$HOME_DIR/other
mkdir -p "$other" "$demo/.git/refs/heads"
echo 'ref: refs/heads/master' > "$demo/.git/HEAD"
echo 407c3980aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa > "$demo/.git/refs/heads/master"

run 'echo cargo build'
run 'ls -l'
run "seq -f 'test number %03g ... ok' 1 120; (exit 101)"
run 'cat missing-file.txt'
run "for i in 1 2 3; do echo cargo test \$i; done"
run 'cd ../other'
run 'echo from the other directory'
run 'false'
run 'cd ../demo/src'
run 'grep -n println main.rs'
run 'cd ..'
run 'clear'
wait_for_input
sleep_ms 300   # the recorder commits in batches
shot terminal                          # 01

key ctrl+shift+r
shot open                              # 02

# Typed right behind the shortcut: all of it goes to the palette.
key Escape
shot closed                            # 03
same 01-terminal 03-closed
key ctrl+shift+r
type_text 'cargo'
shot query                             # 04
key alt+e
shot failed                            # 05
key ctrl+a BackSpace
shot failed-all-text                   # 06
key alt+d
shot failed-everywhere                 # 07
key alt+e alt+e Down Down Down
shot selection                         # 08
key alt+e
key Down Down
shot failed-preview                    # 09
key Tab
shot full-output                       # 10
key Home
shot full-output-start                 # 11

# The toggle key closes it while the text field has the focus.
key ctrl+shift+r
shot toggled-closed                    # 12
same 01-terminal 12-toggled-closed

# Enter leaves the command at the prompt.
prompts=$(prompt_count)
key ctrl+shift+r
type_text 'grep println'
key Return
shot pasted                            # 13
[ "$(prompt_count)" = "$prompts" ] || fail "Enter ran the command"
key ctrl+u

# Ctrl+Enter runs it.
PROMPTS_SEEN=$(prompt_count)
key ctrl+shift+r
type_text 'for cargo'
shot before-rerun                      # 14
key ctrl+Return
wait_for_prompt
shot rerun                             # 15

# With something typed already it only pastes, behind that.
wait_for_input
prompts=$(prompt_count)
type_text 'echo typed '
key ctrl+shift+r
type_text 'grep println'
shot typed-open                        # 16
key ctrl+Return
sleep_ms 300
shot typed-pasted                      # 17
[ "$(prompt_count)" = "$prompts" ] || fail "Ctrl+Enter ran a command behind typed text"
PROMPTS_SEEN=$prompts
key Return
wait_for_prompt
shot typed-run                         # 18

# Delete asks first.
wait_for_input
sleep_ms 300
key ctrl+shift+r
type_text 'missing'
shot before-delete                     # 19
key Delete
shot confirm                           # 20
key Escape
shot kept                              # 21
same 19-before-delete 21-kept
key Delete Delete
shot deleted                           # 22
key Escape

# Copies go to the clipboard of the terminal.
key ctrl+shift+r
type_text 'for cargo'
sleep_ms 300
key ctrl+c
shot copied                            # 23
key Escape ctrl+shift+v
shot copy-pasted                       # 24
key ctrl+u

# A click outside closes it, and does not reach the terminal.
key ctrl+shift+r
click_cell 0 33
shot clicked-outside                   # 25
close_terminal

grep -a 'History palette' "$STATE/alacritty.log" >&2
history_expect 'map(select(.command | contains("missing"))) == []'
history_expect 'map(select(.command | startswith("for i in"))) | length == 2'
history_expect 'map(select(.command | startswith("grep"))) | length == 1'
# What was on the line: the typed text with the pasted command behind it.
history_expect 'map(select(.command == "echo typed grep -n println main.rs")) | length == 1'
! grep -qF 'other directory' "$STATE/alacritty.log" || fail "command text is in the log"
