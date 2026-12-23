# Links together with command block decorations: each gets its own clicks.
. "$HERE/links.sh"
links_setup
PROMPT_COLS=20                         # "demo@claritty:demo$ "

run_in_term 'true'
run_in_term 'ls -lgo README.md'
run_in_term '(echo "docs/ is missing"; exit 3)'
hover 60 8
shot none                              # 01

# A link on the row of a command, left of its buttons and chips, and its menu.
name=$((PROMPT_COLS + 10))
hover $name 1
shot link-and-buttons                  # 02
open_menu $name 1
shot link-buttons-and-menu             # 03
differ 02-link-and-buttons 03-link-buttons-and-menu
key Escape

# Clicks on a chip do nothing, clicks on a button only what it says.
hover $((GRID_COLS - 2)) 1
shot chip                              # 04
click_link $((GRID_COLS - 2)) 1
open_menu $((GRID_COLS - 2)) 1
shot chip-clicked                      # 05
same 04-chip 05-chip-clicked
click_link $((GRID_COLS - 33)) 1
shot button-clicked                    # 06
sleep_ms 1600
hover 60 8
shot nothing-left                      # 07
same 01-none 07-nothing-left

# The pinned header hides a row full of links.
run_in_term 'clear; for i in $(seq 60); do echo README.md; done'
hover 60 5
shot header                            # 08
hover 3 0
shot on-header                         # 09
same 08-header 09-on-header
click_link 3 0
open_menu 3 0
sleep_ms 450
double_click_cell 3 0
sleep_ms 450
hold ctrl click_link 3 0
shot header-clicked                    # 10
same 08-header 10-header-clicked
hover 3 1
shot below-header                      # 11
differ 08-header 11-below-header

# Nothing in the output of a remote shell is here.
run_in_term 'ssh() { ls "$@"; }; clear'
run_in_term 'ssh README.md'
run_in_term 'ls README.md'
hover 60 8
shot remote-none                       # 12
hover 3 1
shot remote                            # 13
same 12-remote-none 13-remote
hover 3 3
shot local                             # 14
differ 12-remote-none 14-local
nothing_ran
