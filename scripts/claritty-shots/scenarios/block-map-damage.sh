# What the compositor is told when the map shows, changes and hides.
#@option blocks.map="Auto"
#@option debug.log_level="Trace"
#@option debug.highlight_damage=true
. "$HERE/map-lib.sh"
blocks_start
map_commands
run_in_term "seq 100"
mouse_move_cell 50 15
sleep_ms 1800

# The map is 20/1000 of the window.
hiding() {
  scroll 2
  key shift+End
  sleep_ms 900
  since
  sleep_ms 1200
}
msg_config 'blocks.pinned_header=false'
hiding
at_most 'hiding' 25
shot hidden                            # 01

# The chips in the pinned header make room for the map, and return to where it was. That does not
# damage the space between the two.
msg_config 'blocks.pinned_header=true'
hiding
at_most 'hiding, with a header' 45

# Only the highlighted mark, which is on the map.
msg_config 'blocks.map="Always"'
map_move 100
sleep_ms 500
since
mouse_move_cell 50 15
sleep_ms 500
at_most 'card' 200
shot card-gone                         # 02

# Typing does not change it.
since
type_text x
sleep_ms 300
at_most 'typing' 80
shot typing                            # 03
