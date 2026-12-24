# Without padding the bar is exactly one row high.
#@size 80x10
#@option window.padding={x=0,y=0}
#@option status_bar.enabled=true
. "$HERE/status-bar-lib.sh"
PAD_X=0 PAD_Y=0
update_geometry
bar_setup

lines_are 10
run_in_term 'seq 40'
shot bottom                            # 01
configure 'status_bar.position="Top"'
BAR_TOP=1
sleep_ms 300
lines_are 10
run_in_term 'seq 40'
shot top                               # 02
