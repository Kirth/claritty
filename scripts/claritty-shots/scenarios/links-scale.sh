# The menu at scale factor 2. Only sway can change the scale, on X11 it stays at 1.
#@size 80x24
. "$HERE/links.sh"
links_setup
if [ "$BACKEND" = wayland ]; then
  swaymsg -q output HEADLESS-1 scale 2
  # The pointer's range is the whole output, which has half the size now.
  cell_px() {
    echo "$(( 2 * (WIN_X + PAD_X + $1 * CELL_W + CELL_W / 2) )) $(( 2 * (WIN_Y + PAD_Y + $2 * CELL_H + CELL_H / 2) ))"
  }
  sleep_ms 500
  update_geometry
fi
LS='ls -lgo --time-style=long-iso'
run_in_term "$LS"
find_output docs "$LS"
click_link $((COL + 1)) "$ROW"
shot directory
key Escape
hover $((COL + 1)) "$ROW"
shot hover
