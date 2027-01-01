# Without the option there is neither a button nor a panel.
#@option blocks.table=false
. "$HERE/links.sh"
. "$HERE/table-lib.sh"
tables
run_in_term pods
mouse_move_cell 90 20
sleep_ms 300
shot before                            # 01
toggle_table
shot key                               # 02
same 01-before 02-key
mouse_move_cell 45 0
sleep_ms 300
shot no-button                         # 03
