# The map on a bright background.
#@option blocks.map="Auto"
#@option colors.primary.background="#fdf6e3"
#@option colors.primary.foreground="#30404a"
#@option colors.normal.black="#fdf6e3"
. "$HERE/map-lib.sh"
blocks_start
map_commands
start_in_term "seq 200; sleep 30"
sleep_ms 1000
key ctrl+shift+alt+Up
shot scrolled                          # 01
map_move $(( $(map_height) - 20 ))
shot card                              # 02
