# What block-map-status and block-map-status-top do, sourced by them after map-lib.sh.

# same_part grid|bar SHOT SHOT: compare only the terminal, or only the status bar.
same_part() {
  local part=$1 y height shot
  height=$(map_height) y=$(map_top)
  if [ "$part" = bar ]; then
    y=$(( BAR_TOP ? 0 : y + height )) height=$(( BAR_TOP ? y + $(map_top) : WIN_H - y ))
  fi
  for shot in "$2" "$3"; do
    magick "$OUT_DIR/$shot.png" -crop "${WIN_W}x$height+0+$y" +repage "$STATE/$shot-$part.png"
  done
  "$HERE/compare" "$STATE/$2-$part.png" "$STATE/$3-$part.png" || fail "the $part of $2 and $3 differs"
}

blocks_start
map_commands
mouse_move_cell 40 10
sleep_ms 1800
shot bottom                            # 01
scroll 10
shot scrolled                          # 02
same_part bar 01-bottom 02-scrolled

# A click gets to the same place as the key.
first=$(red_marks 02-scrolled | head -n1)
key ctrl+shift+alt+Up
for _ in 1 2 3 4 5 6 7 8 9; do key ctrl+shift+alt+Up; done
shot first-failed                      # 03
key shift+End
map_click "$first"
mouse_move_cell 40 10
shot clicked                           # 04
same_part grid 03-first-failed 04-clicked

# The topmost and the last pixel of the map are the ends of the scrollback.
map_move "$first"
be_button_down 1
map_move 0
sleep_ms 100
be_button_up 1
map_move 2
shot top-card                          # 05
mouse_move_cell 40 10
shot top                               # 06
key shift+Home
shot top-expected                      # 07
same_part grid 06-top 07-top-expected
map_click "$(( $(map_height) - 1 ))"
shot bottom-card                       # 08
mouse_move_cell 40 10
sleep_ms 1800
shot bottom-again                      # 09
same_part grid 01-bottom 09-bottom-again

# The bar's own row is not a part of the map: a click there is for the bar, whose last part opens
# the history, and does not scroll.
scroll 10
shot before-bar                        # 10
map_move "$(( BAR_TOP ? -CELL_H / 2 - 2 : $(map_height) + CELL_H / 2 ))"
be_button_down 1
be_button_up 1
sleep_ms 500
shot bar-clicked                       # 11
differ 10-before-bar 11-bar-clicked
key Escape
mouse_move_cell 40 10
shot after-bar                         # 12
same_part grid 10-before-bar 12-after-bar

# With the header of a block pinned at the top.
run_in_term "seq 60"
scroll 2
map_move 60
shot header                            # 13
