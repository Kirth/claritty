# The same as `look` and the palette, large enough to see the details.
#@size 70x26
#@scale 2
#@colors default
#@option completion.paths=true
#@option status_bar.enabled=true
#@option prompt.managed=true
#@option blocks.context_rows=true
. "$HERE/look-lib.sh"
look_setup

run_in_term 'cd ~/Work'
run_in_term 'clear'
type_text 'ls ./'
pause
shot list                              # 01
key Down Down
pause
shot list-chosen                       # 02
key Escape
key ctrl+u
look_history
run_in_term 'clear'
key ctrl+shift+r
type_text 'git'
sleep_ms 600
shot search                            # 03
key F1
shot help                              # 04
key Escape
key ctrl+f
shot menu                              # 05
key Escape Escape
