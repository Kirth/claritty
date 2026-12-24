# A link in the last column: it is there without the map, and not below it.
. "$HERE/map-lib.sh"
. "$HERE/links.sh"
links_setup
run_in_term "seq 60"
run_in_term "printf '%*s\n' $GRID_COLS README.md"
ROW=$((GRID_LINES - 2))
hover 50 15
shot no-link                           # 01
hover $((GRID_COLS - 1)) $ROW
shot link                              # 02
differ 01-no-link 02-link
hover 50 15
msg_config 'blocks.map="Always"'
shot map                               # 03
hover $((GRID_COLS - 1)) $ROW
shot covered                           # 04
right_click_cell $((GRID_COLS - 1)) $ROW
sleep_ms 300
shot no-menu                           # 05
same 04-covered 05-no-menu
# The rest of the name is still one.
hover $((GRID_COLS - 3)) $ROW
shot beside                            # 06
differ 03-map 06-beside
