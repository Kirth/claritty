# Links leave text selection and mouse reporting alone.
#@option debug.log_level="Debug"
. "$HERE/links.sh"
links_setup

# copied TEXT N: what is selected, going by what the clipboard gets of it.
copied() {
  key ctrl+shift+c
  sleep_ms 100
  type_text 'echo '
  key ctrl+shift+v
  pasted "echo $1" "$2"
  key ctrl+u
}

run_in_term 'clear; echo docs README.md Cargo.toml other words'
hover 60 10
shot none                              # 01
hover 7 0
drag_cells 7 0 20 0
shot drag                              # 02

# The right button opens the menu of a link and leaves the selection as it is.
open_menu 1 0
shot selection-with-menu               # 03
differ 02-drag 03-selection-with-menu
key Escape
hover 60 10
shot selection-kept                    # 04
# Elsewhere it changes the selection.
right_click_cell 28 0
shot expanded                          # 05
differ 04-selection-kept 05-expanded

# A single click clears the selection, and does nothing else.
click_link 1 0
sleep_ms 300
hover 60 10
shot cleared                           # 06
same 01-none 06-cleared
click_link 1 0
sleep_ms 450
hover 60 10
shot single-click                      # 07
same 01-none 07-single-click

# A double click on a link does what is first in its menu, without selecting the word.
double_click_link 1 0
pasted "cd '$demo/docs'"
nothing_ran
key ctrl+u
hover 60 10
shot double-click-link                 # 08
same 01-none 08-double-click-link
# One more click selects the line.
hover 1 0
be_button_down 1; be_button_up 1; be_button_down 1; be_button_up 1; be_button_down 1; be_button_up 1
pasted "cd '$demo/docs'" 2
nothing_ran
key ctrl+u
hover 60 10
shot triple-click                      # 09

# On other text it selects the word.
double_click_link 28 0
hover 60 10
shot double-click-word                 # 10
differ 01-none 10-double-click-word
copied other 1

# An application with mouse reporting gets clicks, unless Shift is held.
run_in_term 'clear'
start_in_term "clear; echo docs; printf '\\e[?1000h\\e[?1006h'; cat -v"
sleep_ms 300
hover 40 10
shot mouse-none                        # 11
hover 1 0
shot mouse-hover                       # 12
same 11-mouse-none 12-mouse-hover
click_link 1 0
wait_for_text '[<0;2;1M'
open_menu 1 0
wait_for_text '[<2;2;1M'
shot mouse-click                       # 13
hold shift open_menu 2 0
shot mouse-shift-click                 # 14
differ 13-mouse-click 14-mouse-shift-click
[ "$(text_count '[<2;3;1M')" = 0 ] || fail 'the application got the click'
