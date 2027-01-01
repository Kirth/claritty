# What can be done with a row is what can be done with the link in it.
. "$HERE/links.sh"
. "$HERE/table-lib.sh"
tables
run_in_term files
toggle_table
shot opened                            # 01
key F10
sleep_ms 500
shot menu                              # 02
key Escape
sleep_ms 300
shot menu-closed                       # 03
same 01-opened 03-menu-closed
right_click_cell 20 4
sleep_ms 500
shot menu-of-directory                 # 04
key Escape
sleep_ms 200
key End F10
sleep_ms 500
shot no-actions                        # 05
key Return
sleep_ms 500
shot copied                            # 06
nothing_ran
key Escape
sleep_ms 200

# At the prompt, which is behind the panel, so that closes.
toggle_table
key Home F10
sleep_ms 500
key i
pasted "'README.md'"
shot inserted                          # 07
nothing_ran
key ctrl+u
sleep_ms 200

shot closed                            # 08

# The same as a double click in the terminal.
toggle_table
key Home Down Return
ran "cd 'docs'"
shot entered                           # 09
cwd_is "$demo/docs"
