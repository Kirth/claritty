# With `menu_button = "Left"` a click opens the menu, and the other buttons select text.
#@option links.menu_button="Left"
. "$HERE/links.sh"
links_setup
run_in_term 'clear; echo docs README.md other words'
hover 60 10
shot none                              # 01
click_link 1 0
shot menu                              # 02
differ 01-none 02-menu
key Escape
open_menu 1 0
hover 60 10
shot right-click                       # 03
same 01-none 03-right-click
sleep_ms 450
double_click_link 1 0
hover 60 10
shot double-click                      # 04
differ 01-none 04-double-click
nothing_ran
