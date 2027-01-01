# A table that is wider than the window, whose lines the terminal wrapped.
. "$HERE/links.sh"
. "$HERE/table-lib.sh"
tables
run_in_term containers
toggle_table
shot wide                              # 01
key Right Right Right Right Right Right
sleep_ms 200
shot ports                             # 02
key Right
sleep_ms 200
shot last                              # 03
key Left Left Left ctrl+s
sleep_ms 300
shot by-creation                       # 04
key Escape
run_in_term clear
resize 44 16
run_in_term pods
shot narrow-wrapped                    # 05
toggle_table
shot narrow                            # 06
key Right Right Right ctrl+s
sleep_ms 300
shot narrow-status                     # 07
