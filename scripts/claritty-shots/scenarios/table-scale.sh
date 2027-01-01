# The panel at twice the size.
#@scale 2
. "$HERE/links.sh"
. "$HERE/table-lib.sh"
tables
run_in_term pods
mouse_move_cell 45 0
sleep_ms 300
shot button                            # 01
toggle_table
key Right Right ctrl+s
type_filter run
shot panel                             # 02
