# The status bar in its four states: at the prompt, while a command runs, after a failure, and on
# another host.
#@size 120x12
#@option status_bar.enabled=true
#@option status_bar.clock=true
#@option status_bar.host_rules=[{pattern="*api-eu*",label="PROD"}]
. "$HERE/status-bar-lib.sh"
bar_repository Computer/work/alacritty claritty
bar_setup

run_in_term 'cd ~/Computer/work/alacritty'
run_in_term 'echo x > a; echo x > b; echo x > new; sleep 1.2'
sleep_ms 600
shot prompt                            # 01

run_in_term 'bash -c "echo no; exit 101"'
sleep_ms 600
shot failed                            # 02

start_in_term 'seq 1318; sleep 9'
sleep_ms 1500
shot running                           # 03
key ctrl+c
wait_for_prompt

# What the shell here says is behind the first words, so it looks like one there.
run_in_term 'clear'
run_in_term 'ssh() { sleep 3; }'
start_in_term 'ssh deploy@api-eu-1'
sleep_ms 1200
shot connecting                        # 04
wait_for_prompt
# From here on the shell reports to be on another host.
run_in_term "PS1='\\[\\e]7;file://api-eu-1/srv/api\\a\\]> '"
run_in_term 'true'
sleep_ms 400
shot remote                            # 05
