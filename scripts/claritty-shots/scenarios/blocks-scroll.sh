# The pinned header, and jumping between prompts.
. "$HERE/blocks-lib.sh"
blocks_start

run_in_term "echo first"
run_in_term "seq -f 'building part %g of 60' 60; (exit 2)"
key Return
wait_for_prompt
run_in_term "for i in 1 2 3; do echo \"\$i\"; done; seq -f 'a rather long command line, elided in the header %g' 40 # and more, and more"
shot header-long-command               # 01
key ctrl+shift+Up
shot previous-1                        # 02
key ctrl+shift+Up
shot previous-2                        # 03
mouse_move_cell 50 15
scroll -2
shot header-failed                     # 04
key ctrl+shift+Up ctrl+shift+Up
shot previous-first                    # 05
key ctrl+shift+Down
shot next-1                            # 06
same 03-previous-2 06-next-1
key ctrl+shift+Down
shot next-2                            # 07
same 02-previous-1 07-next-2
key ctrl+shift+Down
shot next-bottom                       # 08
same 01-header-long-command 08-next-bottom

# Selecting up to the topmost row uncovers it, and so does vi mode.
drag_cells 30 5 2 0
shot selection-on-top                  # 09
click_cell 50 20
key ctrl+shift+space
shot vi-mode                           # 10
key ctrl+shift+space

# While a command runs, with its output filling the window.
start_in_term "seq -f 'line %g' 50; sleep 30"
wait_for_text "line 50"
sleep_ms 1100
shot header-running                    # 11
key ctrl+c
wait_for_prompt
