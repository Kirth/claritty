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
