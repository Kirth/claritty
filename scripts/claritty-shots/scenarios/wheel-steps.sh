# Checks the harness itself: `scroll N` must be exactly N wheel notches on
# every backend (3 lines each), including odd counts and direction changes.
# The bottom view starts at "line 172"; each shot name says the top line.
run_in_term "seq -f 'line %03g' 1 200"
mouse_move_cell 50 15
scroll 1
shot up1-top169
scroll 2
shot up3-top163
scroll -1
shot up2-top166
scroll 3
shot up5-top157
key shift+Home   # clamped at the top: only the two notches down may count
scroll -2
shot home-down2-top006
