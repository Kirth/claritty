# Less and less fits.
#@size 110x8
#@option status_bar.enabled=true
#@option status_bar.clock=true
. "$HERE/status-bar-lib.sh"
bar_repository projects/clients/website/frontend feature/navigation
bar_setup

run_in_term 'cd ~/projects/clients/website/frontend'
run_in_term 'echo x > a; clear'
sleep_ms 600
shot prompt-110                        # 01
for cols in 80 60 45 30 14; do
  resize "$cols" 8
  shot "prompt-$cols"                  # 02 to 06
done
resize 110 8
run_in_term clear
start_in_term 'seq -s, 40; sleep 30; echo a long command line which goes on'
sleep_ms 1200
for cols in 110 80 60 45 30 14; do
  resize "$cols" 8
  shot "running-$cols"                 # 07 to 12
done
key ctrl+c
wait_for_prompt
