# Shared by the block-map* scenarios.
. "$HERE/blocks-lib.sh"

# Change options of the running terminal.
msg_config() {
  "$bin" msg --socket "$(ls "$XDG_RUNTIME_DIR"/Alacritty-*.sock | head -n1)" config "$@" || fail 'no answer'
  sleep_ms 300
}

differ() { ! "$HERE/compare" "$OUT_DIR/$1.png" "$OUT_DIR/$2.png" >/dev/null || fail "$1 and $2 are the same"; }

# A few dozen commands, some of them failing, with a lot of output or both.
map_commands() {
  local i
  run_in_term "make() { seq -f \"\$1 %g\" \$2; return \$3; }"
  for i in 1 2 3; do
    run_in_term "make lint 12 0"
    run_in_term "make test $((60 * i)) 2"
    run_in_term "git status --short"
    run_in_term "ls -l"
    run_in_term "make docs $((100 / i)) 0"
    run_in_term "cat missing"
    run_in_term "make build 45 0"
    run_in_term "true"
  done
}

# map_move Y: move the pointer to the map, Y pixels below its top.
map_move() {
  log "map_move $1"
  be_mouse_move $(( (WIN_X + PAD_X + (GRID_COLS - 1) * CELL_W + CELL_W / 2) * ${POINTER_SCALE:-1} )) \
    $(( (WIN_Y + $(map_top) + $1) * ${POINTER_SCALE:-1} ))
}
map_click() { map_move "$1"; be_button_down 1; be_button_up 1; }
map_top() { echo $(( PAD_Y + BAR_LINES * BAR_TOP * CELL_H )); }
map_height() { echo $(( GRID_LINES * CELL_H )); }

# red_marks SHOT: height of the centre of every mark of a failed command, top to bottom.
red_marks() {
  local scale=${POINTER_SCALE:-1}
  magick "$OUT_DIR/$1.png" -crop "1x$(( $(map_height) * scale ))+$(( (WIN_W - 8) * scale ))+$(( $(map_top) * scale ))" \
    +repage -depth 8 rgb:- | od -An -v -tu1 -w3 | awk -v scale="$scale" '
      { red = $1 > 1.8 * $2 && $1 > 90 }
      red && !was { start = NR }
      !red && was { print int((start + NR - 2) / 2 / scale) }
      { was = red }'
}
