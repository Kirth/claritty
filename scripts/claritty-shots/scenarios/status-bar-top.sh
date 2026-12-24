# The bar above the terminal. The pinned header of a block goes below it.
#@size 90x12
#@option status_bar.enabled=true
#@option status_bar.position="Top"
. "$HERE/status-bar-lib.sh"
bar_setup

lines_are 12
run_in_term 'ls missing'
shot prompt                            # 01
run_in_term 'seq 40'
wait_for_input
shot header                            # 02

# Rows are where they look like: a click reports the first one.
start_in_term "printf '\\e[?1049h\\e[H\\e[?1000h\\e[?1006h'; echo REA''DY; cat -v; printf '\\e[?1000l\\e[?1049l'"
wait_for_text READY
sleep_ms 400
bar_click 400
sleep_ms 200
! grep -aqF '^[[<' "$STATE/alacritty.recording" || fail 'the program got a click on the bar'
click_cell 5 0
key Return
wait_for_text '^[[<0;6;1M'
key ctrl+d
wait_for_prompt

configure 'scrolling.history="x"'
key ctrl+shift+f
type_text '3'
sleep_ms 300
shot message-and-search                # 03
key Escape
configure --reset

# To the other side.
configure 'status_bar.position="Bottom"'
BAR_TOP=0
sleep_ms 300
lines_are 12
run_in_term 'seq 40'
shot moved                             # 04
