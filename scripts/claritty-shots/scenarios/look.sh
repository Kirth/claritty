# The colors Claritty has by default, in the list of paths, the status bar and a managed prompt.
#@size 72x27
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
run_in_term 'false'
shot failed                            # 03
run_in_term 'ls --color=always; seq 3'
shot colors                            # 04
run_in_term 'clear; for i in 0 1 2 3 4 5 6 7; do printf "\e[3${i}mnormal \e[9${i}mbright \e[2;3${i}mdim\e[0m \e[4${i}m  \e[10${i}m  \e[0m\n"; done'
shot palette                           # 05
start_in_term 'sleep 3'
sleep_ms 1500
shot running                           # 06
wait_for_prompt
