# Links leave text selection and mouse reporting alone.
. "$HERE/links.sh"
links_setup
run_in_term 'clear; echo docs README.md Cargo.toml'
hover 7 0
drag_cells 7 0 20 0
shot drag                              # 01
# The first click only clears the selection, like for hints.
click_link 7 0
shot cleared                           # 02
sleep_ms 500
click_link 7 0
shot menu                              # 03
key Escape
sleep_ms 500
hover 7 0
click_cell 7 0
click_cell 7 0
shot double-click                      # 04
click_cell 60 10

# An application with mouse reporting gets clicks, unless Shift is held.
run_in_term 'clear'
start_in_term "clear; echo docs; printf '\\e[?1000h\\e[?1006h'; cat -v"
sleep_ms 300
hover 40 10
shot mouse-none                        # 05
hover 1 0
shot mouse-hover                       # 06
same 05-mouse-none 06-mouse-hover
click_link 1 0
wait_for_text '[<0;2;1M'
shot mouse-click                       # 07
hold shift click_link 2 0
shot mouse-shift-click                 # 08
[ "$(text_count '[<0;3;1M')" = 0 ] || fail 'the application got the click'
