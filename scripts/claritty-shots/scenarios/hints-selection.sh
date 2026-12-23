# URL hint underline on hover, then a mouse selection.
run_in_term 'cat README.md'
# Line 0 is the command; line 3 is "See https://example.com/claritty ...".
mouse_move_cell 12 3
shot url-hover
# Select "Demo" through "details" with a left-button drag.
drag_cells 2 1 15 3
shot drag-selection
# Double-click selects a word.
click_cell 2 0
click_cell 2 0
shot double-click-word
