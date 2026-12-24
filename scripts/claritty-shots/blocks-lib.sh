# Shared by the blocks-* scenarios.

# Start with an empty screen in a shell that reports its commands. The command
# clearing the screen has no rows left, so it is not decorated.
blocks_start() {
  run_in_term "source '$REPO/extra/shell-integration/claritty.bash'"
  run_in_term "clear"
}

# Fail unless two shots of this scenario have the same pixels.
same() {
  "$HERE/compare" "$OUT_DIR/$1.png" "$OUT_DIR/$2.png" || fail "$1 and $2 differ"
}

# Frames drawn so far. Needs `debug.log_level="Trace"`.
frames() { grep -ac 'Drawing a frame' "$STATE/alacritty.log"; }

# Damage of the largest frame since `since`, in thousandths of the window. Fails without a frame.
# Needs `debug.highlight_damage=true` and `debug.log_level="Trace"`.
since() { LOG_LINES=$(wc -l < "$STATE/alacritty.log"); }
damaged() {
  tail -n "+$((LOG_LINES + 1))" "$STATE/alacritty.log" | grep -a 'Frame damage: ' \
    | awk -v window=$((WIN_W * WIN_H)) '
      { area = 0
        while (match($0, /width: [0-9]+, height: [0-9]+/)) {
          split(substr($0, RSTART, RLENGTH), size, /[^0-9]+/)
          area += size[2] * size[3]
          $0 = substr($0, RSTART + RLENGTH)
        }
        if (area > max) max = area }
      END { if (!NR) exit 1; print int(max * 1000 / window) }' || fail 'nothing was drawn'
}
at_most() {
  local got; got=$(damaged) || exit 1
  log "$1: $got/1000 of the window damaged"
  [ "$got" -le "$2" ] || fail "$1 damaged $got/1000 of the window, expected at most $2"
}
