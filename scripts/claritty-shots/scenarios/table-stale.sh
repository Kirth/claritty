# Nothing stale stays on the screen from the panel for tables, see overlay-stale.
#@size 110x34
. "$HERE/links.sh"
. "$HERE/stale-lib.sh"
. "$HERE/table-lib.sh"
tables
run_in_term 'seq 5'
run_in_term pods
mouse_move_cell 45 6
complete button
toggle_table
complete opened
key Right Right ctrl+s
sleep_ms 300
complete sorted
key Down Down
complete moved
type_filter 'web'
complete filtered
key F10
sleep_ms 500
# The notice is over by then.
sleep_ms 2200
complete no-actions
key ctrl+t
sleep_ms 2200
complete copied
key Escape
sleep_ms 300
complete filter-cleared
key Escape
complete closed
run_in_term 'clear; everything'
toggle_table
key Tab
sleep_ms 300
complete second
key Escape
complete second-closed
