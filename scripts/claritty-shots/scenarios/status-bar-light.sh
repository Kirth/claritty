# On a light background.
#@size 110x10
#@option colors.primary.background="#fdf6e3"
#@option colors.primary.foreground="#30404a"
#@option colors.normal.black="#fdf6e3"
#@option status_bar.enabled=true
#@option status_bar.host_rules=[{pattern="*prod*",label="PROD"},{pattern="web*",label="web",color="#2070c0"}]
. "$HERE/status-bar-lib.sh"
bar_repository work/project
bar_setup

run_in_term 'cd ~/work/project'
run_in_term 'echo x > a; true'
sleep_ms 600
shot prompt                            # 01
run_in_term 'false'
sleep_ms 600
shot failed                            # 02
run_in_term 'ssh() { sleep 3; }'
start_in_term 'ssh me@prod-1'
sleep_ms 1200
shot remote                            # 03
wait_for_prompt
start_in_term 'ssh web1'
sleep_ms 1200
shot remote-color                      # 04
wait_for_prompt
