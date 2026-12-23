# The history palette gives up parts of itself in small windows.
#@size 80x24
run() { wait_for_input; run_in_term "$1"; }
run "seq 1 30"
run 'echo a somewhat longer command line that does not fit into a small window at all'
run 'ls -l'
run 'false'
wait_for_input
sleep_ms 300
key ctrl+shift+r
shot 80x24                             # 01
resize 60 16
shot 60x16                             # 02
resize 40 10
shot 40x10                             # 03
key Delete
shot 40x10-confirm                     # 04
key Escape Down Tab
shot 40x10-output                      # 05
key Tab
resize 20 4
shot 20x4                              # 06
resize 80 24
shot 80x24-again                       # 07
key Escape
shot closed                            # 08
close_terminal
