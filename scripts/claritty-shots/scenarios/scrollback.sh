# 200 numbered lines, then scroll back with the mouse wheel and with keys.
run_in_term "seq -f 'line %03g' 1 200"
shot bottom
mouse_move_cell 50 15
scroll 5            # 5 notches x scrolling.multiplier (3) = 15 lines up
shot wheel-up-15
key shift+Page_Up   # one more page
shot shift-pageup
key shift+Home      # to the top of the history
shot top
scroll -2
shot wheel-down-6
