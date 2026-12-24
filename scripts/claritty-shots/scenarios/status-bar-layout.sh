# The bar has a row for itself: the terminal gets smaller, and nothing is covered.
#@size 80x14
#@option status_bar.enabled=true
#@option keyboard.bindings=[{key="F9",action="ToggleStatusBar"}]
. "$HERE/status-bar-lib.sh"
bar_setup

lines_are 14
run_in_term 'seq 30'
shot shown                             # 01

# Without the bar the row belongs to the terminal.
key F9
BAR_LINES=0 GRID_LINES=15
sleep_ms 200
lines_are 15
shot hidden                            # 02
key F9
BAR_LINES=1 GRID_LINES=14
sleep_ms 200
lines_are 14
configure 'status_bar.enabled=false'
sleep_ms 200
lines_are 15
configure 'status_bar.enabled=true'
sleep_ms 200
lines_are 14

resize 60 9
lines_are 9
run_in_term 'seq 30'
shot resized                           # 03
resize 80 14
lines_are 14

# A program that uses the whole screen gets one without the bar, and clicks on the bar are not for it.
start_in_term "printf '\\e[?1049h\\e[H\\e[?1000h\\e[?1006h'; seq -s \$'\\n' -f 'row %g' 14 | head -c -1; cat -v; printf '\\e[?1000l\\e[?1049l'"
wait_for_text 'row 14'
sleep_ms 500
bar_click 400
bar_click -300
shot alt-screen                        # 04
! grep -aqF '^[[<' "$STATE/alacritty.recording" || fail 'the program got a click on the bar'
click_cell 5 13
key Return
wait_for_text '^[[<0;6;14M'
key ctrl+d
wait_for_prompt

# Selections and vi mode reach the last row, and not further.
run_in_term 'clear'
run_in_term 'seq 101 120'
drag_cells 0 10 3 12
shot selection                         # 05
key ctrl+shift+space
key g g shift+g k
shot vi                                # 06
key ctrl+shift+space

# From the bottom: the bar, messages, the search.
configure 'scrolling.history="x"' || true
key ctrl+shift+f
type_text '11'
sleep_ms 300
shot message-and-search                # 07
configure --reset
key Escape

# Text that is larger or smaller.
key ctrl+equal ctrl+equal ctrl+equal
sleep_ms 300
shot larger                            # 08
key ctrl+0
sleep_ms 300
lines_are 14

if [ "$BACKEND" = wayland ]; then
  swaymsg -q '[app_id=claritty-shots] fullscreen enable'
  sleep_ms 500
  run_in_term 'seq 100'
  shot fullscreen                      # 09
  swaymsg -q '[app_id=claritty-shots] fullscreen disable, resize set width 736 px height 282 px, move position 0 0'
  sleep_ms 500
  swaymsg -q output HEADLESS-1 scale 2
  sleep_ms 800
  run_in_term 'seq 30'
  shot scale-2                         # 10
fi
