# The panel for tables: opened with its button and its key, sorted, filtered and copied from.
. "$HERE/links.sh"
. "$HERE/table-lib.sh"
tables

run_in_term 'echo no table'
run_in_term pods
mouse_move_cell 60 0
sleep_ms 300
shot no-button                         # 01
mouse_move_cell 90 20
sleep_ms 200
shot before                            # 02
mouse_move_cell 45 2
sleep_ms 300
shot button                            # 03
# Left of "Copy output".
mouse_move_cell $((GRID_COLS - 40)) 2
sleep_ms 200
click_cell $((GRID_COLS - 40)) 2
sleep_ms 400
shot opened                            # 04
differ 03-button 04-opened
key Escape
mouse_move_cell 90 20
sleep_ms 300
shot closed                            # 05
same 02-before 05-closed

toggle_table
shot opened-with-key                   # 06
same 04-opened 06-opened-with-key
# The age is the fifth column.
key Right Right Right Right Right ctrl+s
sleep_ms 300
shot by-age                            # 07
key ctrl+s
sleep_ms 300
shot by-age-descending                 # 08
key ctrl+s
sleep_ms 300
shot as-printed                        # 09
key Home
type_filter 'web'
shot filtered                          # 10
key ctrl+a
type_filter 'status:crash'
shot filtered-column                   # 11
key ctrl+a
type_filter '-running xyz'
shot nothing                           # 12
key Escape
sleep_ms 300
shot filter-cleared                    # 13
key ctrl+shift+t
sleep_ms 300
shot toggled                           # 14
same 02-before 14-toggled

# The size in the disks, by clicking its name.
run_in_term 'clear; disks'
toggle_table
shot disks                             # 15
key Right Right ctrl+s
sleep_ms 300
shot by-size                           # 16
type_filter '/dev'
key End
key ctrl+c
sleep_ms 200
shot copied-cell                       # 17
key Escape Escape
on_clipboard 1.8T

run_in_term 'clear; disks'
toggle_table
type_filter 'sd'
key ctrl+t
sleep_ms 200
shot copied-table                      # 18
key Escape Escape
on_clipboard "$(printf 'Filesystem\tSize\tUsed\tAvail\tUse%%\tMounted on\n/dev/sda1\t1.8T\t1.6T\t140G\t92%%\t/mnt/data\n/dev/sdb1\t4.0G\t120M\t3.7G\t4%%\t/mnt/my files')"

run_in_term 'clear; everything'
toggle_table
shot several                           # 19
key Tab
sleep_ms 300
shot second                            # 20
