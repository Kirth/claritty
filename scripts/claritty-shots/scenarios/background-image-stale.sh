# With an image behind the text nothing stale stays on the screen when only a part of the window is
# damaged, like overlay-stale has it without one. The text moves, the image does not.
#@size 110x34
. "$HERE/links.sh"
. "$HERE/stale-lib.sh"
. "$HERE/background-image-lib.sh"
links_setup
test_image "$HOME_DIR/image.png" 640 320

run_in_term 'ls -l --color=always'
option 'window.background_image.path="~/image.png"'
complete loaded
type_text 'echo x y z'
complete typed
key BackSpace BackSpace BackSpace
complete erased
key ctrl+u

# A selection that grows, shrinks and goes away.
mouse_move_cell 5 2
mouse_down
mouse_move_cell 40 6
complete selecting
mouse_move_cell 20 4
complete selecting-less
mouse_up
click_cell 60 20
complete deselected

# Popups of the overlay.
find_output README.md 'ls -l'
hover $((COL + 1)) $((ROW + 2))
sleep_ms 700
complete card
right_click_cell $((COL + 1)) $((ROW + 2))
complete menu
key Escape
mouse_move_cell 90 30
complete menu-closed
wait_for_input
key ctrl+shift+r
sleep_ms 300
complete palette
type_text 'ls'
sleep_ms 300
complete palette-search
key Escape
complete palette-closed

# Lines move over the image, as new ones come, in the history, and in a part of the screen.
run_in_term 'seq 60'
complete scrolled
run_in_term 'false'
complete one-line
mouse_move_cell 50 15
scroll 4
complete scrolled-up
scroll -2
complete scrolled-down
scroll -2
run_in_term "printf '\\e[5;15r\\e[15;1H\\n\\n\\n\\e[r\\e[30;1H'"
complete region
run_in_term 'clear'
complete cleared

resize 90 24
complete smaller
run_in_term 'ls -l --color=always'
resize 110 40
complete larger
type_text 'after'
complete typed-larger
key ctrl+u
option 'window.background_image.fit="Contain"'
complete contain
option 'window.opacity=0.6'
type_text 'translucent'
complete translucent
key ctrl+u
option 'window.background_image.path="None"'
complete off
