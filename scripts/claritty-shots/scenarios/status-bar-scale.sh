# On a HiDPI screen.
#@size 80x12
#@scale 2
#@option status_bar.enabled=true
#@option status_bar.clock=true
. "$HERE/status-bar-lib.sh"
bar_repository work/project
bar_setup

run_in_term 'cd ~/work/project'
run_in_term 'echo x > a; ls missing'
sleep_ms 600
shot prompt                            # 01
start_in_term 'seq 20; sleep 9'
sleep_ms 1500
shot running                           # 02
key ctrl+c
wait_for_prompt
