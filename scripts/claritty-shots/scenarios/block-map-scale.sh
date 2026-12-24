# The map at scale factor 2, which only the Wayland backend can set. X11 stays at 1.
#@size 80x24
#@option blocks.map="Auto"
. "$HERE/map-lib.sh"
if [ "$BACKEND" = wayland ]; then
  swaymsg -q output HEADLESS-1 scale 2
  sleep_ms 500
  update_geometry
  # The pointer's range is the whole output, which has half the size now.
  POINTER_SCALE=2
fi
blocks_start
map_commands
key ctrl+shift+alt+Up ctrl+shift+alt+Up
shot scrolled                          # 01
map_move "$(red_marks 01-scrolled | head -n1)"
shot card                              # 02
differ 01-scrolled 02-card
