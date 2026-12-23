# Wayland backend: sway on wlroots' headless backend with the pixman
# renderer (no GPU needed), grim for captures, wtype (virtual-keyboard) for
# keys, and a wlr-virtual-pointer client (vpointer.py) for the mouse.

be_start() {
  cat > "$STATE/sway.conf" <<EOF
output HEADLESS-1 mode 1600x1000 position 0 0 bg #000000 solid_color
default_border none
default_floating_border none
focus_follows_mouse no
xwayland disable
for_window [app_id="claritty-shots"] floating enable, move position 0 0
EOF
  WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 WLR_HEADLESS_OUTPUTS=1 \
    sway --config "$STATE/sway.conf" >"$STATE/server.log" 2>&1 &
  SERVER_PID=$!
  wait_until "sway to start" _sway_ready
  export WAYLAND_DISPLAY SWAYSOCK
  unset DISPLAY
  # Keep one virtual keyboard alive for the whole run: wtype's keyboard goes
  # away when it exits, and without any keyboard the seat drops its keyboard
  # capability, which unfocuses the window between key presses.
  mkfifo "$STATE/kbd.fifo"
  wtype - < "$STATE/kbd.fifo" &
  KBD_PID=$!
  exec 7>"$STATE/kbd.fifo"

  # And one virtual pointer, driven through a pair of FIFOs (see vpointer.py).
  python3 -m pywayland.scanner -i "$CLARITTY_SHOTS_WAYLAND_XML" "$CLARITTY_SHOTS_VPOINTER_XML" \
    -o "$STATE/proto/protocols" >/dev/null 2>&1 || fail "cannot generate pywayland protocol bindings"
  touch "$STATE/proto/protocols/__init__.py"
  mkfifo "$STATE/ptr.cmd" "$STATE/ptr.reply"
  PYTHONPATH=$STATE/proto python3 "$HERE/vpointer.py" 3 1600 1000 \
    < "$STATE/ptr.cmd" 3> "$STATE/ptr.reply" 2>"$STATE/vpointer.log" &
  PTR_PID=$!
  exec 8>"$STATE/ptr.cmd" 9<"$STATE/ptr.reply"
  local ready
  read -r -t "$TIMEOUT" ready <&9 && [ "$ready" = ready ] \
    || fail "virtual pointer did not start: $(cat "$STATE/vpointer.log")"
}

# Send one command to the virtual pointer and wait for the compositor to
# have processed it.
_ptr() {
  local answer
  echo "$*" >&8 && read -r -t "$TIMEOUT" answer <&9 && [ "$answer" = ok ] \
    || fail "virtual pointer failed on '$*': $(cat "$STATE/vpointer.log")"
}
_sway_ready() {
  kill -0 "$SERVER_PID" 2>/dev/null || fail "sway exited: $(tail -n5 "$STATE/server.log")"
  local s; s=$(ls "$XDG_RUNTIME_DIR"/sway-ipc.*.sock 2>/dev/null | head -n1)
  [ -n "$s" ] || return 1
  SWAYSOCK=$s
  WAYLAND_DISPLAY=$(cd "$XDG_RUNTIME_DIR" && ls wayland-* 2>/dev/null | grep -v lock | head -n1)
  [ -n "$WAYLAND_DISPLAY" ] && swaymsg -s "$SWAYSOCK" -t get_version >/dev/null 2>&1
}

be_stop() {
  exec 7>&- 8>&- 9<&- 2>/dev/null
  [ -z "${KBD_PID:-}" ] || kill "$KBD_PID" 2>/dev/null
  [ -z "${PTR_PID:-}" ] || kill "$PTR_PID" 2>/dev/null
  [ -z "${SERVER_PID:-}" ] || { kill "$SERVER_PID" 2>/dev/null; wait "$SERVER_PID" 2>/dev/null; }
}

be_env() { echo "WAYLAND_DISPLAY=$WAYLAND_DISPLAY"; }

_tree_window() {
  swaymsg -t get_tree | jq -r '.. | objects | select(.app_id? == "claritty-shots")
    | "\(.rect.x) \(.rect.y) \(.rect.width) \(.rect.height)"' | head -n1
}

be_wait_window() {
  wait_until "the Alacritty window" _wl_find_window
}
_wl_find_window() { [ -n "$(_tree_window)" ]; }

be_window_geometry() { _tree_window; }

# wtype wants modifiers and keys separately: ctrl+shift+Up -> -M ctrl -M shift -k Up -m ...
be_key() {
  local combo=$1 args=() mods=() part
  IFS=+ read -ra parts <<< "$combo"
  for part in "${parts[@]:0:${#parts[@]}-1}"; do
    case ${part,,} in
      ctrl|control) part=ctrl ;; super|logo|win) part=logo ;; alt|shift) part=${part,,} ;;
      *) fail "unknown modifier $part in $combo" ;;
    esac
    mods+=("$part"); args+=(-M "$part")
  done
  args+=(-k "${parts[-1]}")
  for part in "${mods[@]}"; do args+=(-m "$part"); done
  wtype "${args[@]}"
}
be_type() { wtype -d 8 -- "$1"; }

be_mouse_move() { _ptr move "$1" "$2"; }
be_button_down() { _ptr down "$1"; }
be_button_up() { _ptr up "$1"; }
be_scroll() { _ptr scroll "$1"; }

# Sway keeps a floating window's centre when resizing it; pin it back to 0,0.
be_resize() {
  swaymsg -q "[app_id=claritty-shots] resize set width $1 px height $2 px, move position 0 0"
}

be_capture() {
  local g; g=$(be_window_geometry | awk '{ printf "%d,%d %dx%d", $1, $2, $3, $4 }')
  grim -t ppm -g "$g" "$1"
}
