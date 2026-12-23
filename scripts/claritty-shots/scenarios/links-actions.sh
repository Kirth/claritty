# What the menu and Ctrl+click do: command lines wait at the prompt.
#@option env.EDITOR="nvim"
#@option env.VISUAL=""
#@option debug.log_level="Debug"
. "$HERE/links.sh"
links_setup
LS='ls -lgo --time-style=long-iso'
run_in_term "$LS"

find_output docs "$LS"
click_link "$COL" "$ROW"
key Return
pasted "cd '$demo/docs'"
shot cd                                # 01
nothing_ran
key ctrl+u
hold ctrl click_link "$COL" "$ROW"
pasted "cd '$demo/docs'" 2
shot ctrl-click-cd                     # 02
nothing_ran
key Return
wait_for_prompt
shot cd-confirmed                      # 03

# Printed in ~/demo, used from ~/demo/docs.
find_output 'my files' "$LS"
click_link $((COL + 1)) "$ROW"
key l
pasted "ls -l '$demo/my files'"
key Return
wait_for_prompt
shot listed                            # 04

run_in_term 'clear; cd ..'
run_in_term 'printf "%s\n" "src/main.rs:2:5: note"'
click_link 4 1
key Return
pasted "nvim '+call cursor(2,5)' '$demo/src/main.rs'"
key ctrl+u
click_link 4 1
mouse_move_cell 15 9
shot mouse-in-menu                     # 05
be_button_down 1
be_button_up 1
pasted "'$demo/src/main.rs'" 2   # the first one was in the editor command
shot inserted                          # 06
key ctrl+u
click_link 4 1
key c
sleep_ms 200
type_text 'echo '
key ctrl+shift+v
shot copied                            # 07
nothing_ran
key ctrl+u
# While a command runs there is no prompt.
start_in_term 'clear; echo docs; sleep 100'
click_link 1 0
shot running                           # 08
key o
wait_until 'the directory to be opened' grep -qF "with args [\"$demo/docs\"]" "$STATE/alacritty.log"
