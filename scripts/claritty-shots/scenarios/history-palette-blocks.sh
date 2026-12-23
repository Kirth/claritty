# The palette above command block decorations: it covers them, and the buttons
# on a hovered command do not react below it.
#@size 110x34
. "$HERE/blocks-lib.sh"
blocks_start

run_in_term "echo one; echo two"
run_in_term "ls missing"
run_in_term "ls -l"
run_in_term "seq 10"
wait_for_input
sleep_ms 300   # the recorder commits in batches
shot blocks                            # 01

key ctrl+shift+r
type_text 'ls'
shot open                              # 02

# Hovering commands, next to the panel and behind it.
mouse_move_cell 60 0
shot hover-outside                     # 03
same 02-open 03-hover-outside
key Escape
shot buttons-back                      # 04

# Opened with the pointer resting on a button.
mouse_move_cell $(( GRID_COLS - 12 )) 0
shot on-button                         # 05
key ctrl+shift+r
type_text 'ls'
shot open-on-button                    # 06
same 02-open 06-open-on-button

# The click closes the palette, and nothing else.
mouse_down
mouse_up
mouse_move_cell 60 30
shot clicked                           # 07
same 01-blocks 07-clicked
