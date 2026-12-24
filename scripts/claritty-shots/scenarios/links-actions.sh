# What the menu, double clicks and Ctrl+click do: `cd` and `ls` run, but only at an empty prompt. All
# other command lines wait there.
#@option env.EDITOR="nvim"
#@option env.VISUAL=""
#@option debug.log_level="Debug"
. "$HERE/links.sh"
links_setup
LS='ls -lgo --time-style=long-iso'
run_in_term "$LS"

# These run right away.
find_output docs "$LS"
open_menu "$COL" "$ROW"
key Return
ran "cd 'docs'"
shot cd                                # 01
cwd_is "$demo/docs"
run_in_term 'cd ..'
double_click_link "$COL" "$ROW"
wait_for_prompt
cwd_is "$demo/docs"
run_in_term 'cd /'
hold ctrl click_link "$COL" "$ROW"
wait_for_prompt
cwd_is "$demo/docs"
shot by-clicks                         # 02

# Printed in ~/demo, used from ~/demo/docs.
find_output 'my files' "$LS"
open_menu $((COL + 1)) "$ROW"
key l
ran "ls -l '$demo/my files'"
wait_for_text "it's here.txt"
shot listed                            # 03

# Behind something that was typed they do not.
type_text 'echo '
find_output docs "$LS"
double_click_link "$COL" "$ROW"
pasted "echo cd '.'"
shot typed                             # 04
# Start over: readline would not print the part of the next one that is on the line already.
key ctrl+u
type_text 'echo '
open_menu "$COL" "$ROW"
shot typed-menu                        # 05
key l
pasted "echo ls -l '.'"
nothing_ran
key ctrl+u

run_in_term 'clear; cd ..'
run_in_term 'printf "%s\n" "src/main.rs:2:5: note"'
open_menu 4 1
key Return
pasted "nvim '+call cursor(2,5)' 'src/main.rs'"
key ctrl+u
open_menu 4 1
mouse_move_cell 15 9
shot mouse-in-menu                     # 06
be_button_down 1
be_button_up 1
pasted "'src/main.rs'" 2   # the first one was in the editor command
shot inserted                          # 07
key ctrl+u
open_menu 4 1
key c
sleep_ms 200
type_text 'echo '
key ctrl+shift+v
shot copied                            # 08
nothing_ran
key ctrl+u
# While a command runs there is no prompt.
start_in_term 'clear; echo docs; sleep 100'
open_menu 1 0
shot running                           # 09
key o
wait_until 'the directory to be opened' grep -qF "with args [\"$demo/docs\"]" "$STATE/alacritty.log"
