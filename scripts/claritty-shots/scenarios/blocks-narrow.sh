# Chips never cover text: they are dropped as the window gets narrower.
#@size 60x12
. "$HERE/blocks-lib.sh"
blocks_start

run_in_term "ls missing"
run_in_term "echo a command line of some length"
run_in_term "seq 3; sleep 1.1; (exit 101)"
shot wide                              # 01
mouse_move_cell 30 0
shot wide-hover                        # 02
resize 47 12
shot medium                            # 03
resize 39 12
shot narrow                            # 04
resize 26 12
shot wrapped                           # 05
