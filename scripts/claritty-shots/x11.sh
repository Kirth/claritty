# X11 backend: Xvfb (no window manager), xdotool through XTEST for input,
# ImageMagick `import` for captures. GL comes from Mesa llvmpipe through EGL or
# GLX, both of which Xvfb supports.

be_start() {
  # -displayfd picks a free display number and writes it once it is ready.
  Xvfb -displayfd 3 -screen 0 1600x1000x24 -nolisten tcp -noreset \
    3>"$STATE/display" >"$STATE/server.log" 2>&1 &
  SERVER_PID=$!
  wait_until "Xvfb to start" _x_ready
  export DISPLAY=:$(head -n1 "$STATE/display")
  # Without this winit guesses a scale factor from the virtual screen size.
  export WINIT_X11_SCALE_FACTOR=1
  unset WAYLAND_DISPLAY
}
_x_ready() {
  kill -0 "$SERVER_PID" 2>/dev/null || fail "Xvfb exited: $(tail -n5 "$STATE/server.log")"
  [ -n "$(head -n1 "$STATE/display" 2>/dev/null)" ]
}

be_stop() { [ -z "${SERVER_PID:-}" ] || { kill "$SERVER_PID" 2>/dev/null; wait "$SERVER_PID" 2>/dev/null; }; }

# The environment variables Alacritty needs to reach this display.
be_env() { echo "DISPLAY=$DISPLAY" "WINIT_X11_SCALE_FACTOR=$SCALE"; }

be_wait_window() {
  wait_until "the Alacritty window" _x_find_window
  # No window manager: give the window focus ourselves.
  timeout 5 xdotool windowfocus --sync "$WID" || fail "cannot focus the window"
}
_x_find_window() {
  WID=$(xdotool search --onlyvisible --classname claritty-shots 2>/dev/null | head -n1)
  [ -n "$WID" ]
}

be_window_geometry() {
  xwininfo -id "$WID" | awk '
    /Absolute upper-left X/ { x = $NF } /Absolute upper-left Y/ { y = $NF }
    /^ *Width:/ { w = $NF } /^ *Height:/ { h = $NF }
    END { print x, y, w, h }'
}

be_type() { xdotool type --delay 8 -- "$1"; }
be_key() { xdotool key --delay 8 -- "$1"; }
be_mouse_move() { xdotool mousemove "$1" "$2"; }
be_button_down() { xdotool mousedown "$1"; }
be_button_up() { xdotool mouseup "$1"; }

# XTEST's pointer has no smooth-scroll valuators, so wheel notches are plain
# button 4/5 events, and winit (0.30, X11) turns both the press and the
# release of those buttons into a MouseWheel event: one click scrolls two
# notches. So N notches are N/2 clicks. For the odd one, the button is pressed
# outside the window, where nobody listens, and only released inside it; the
# pointer ends up where it was. (Do not scroll odd counts during a drag.)
be_scroll() {
  local n=$1 button=4 X Y SCREEN WINDOW
  [ "$n" -ge 0 ] || { n=$(( -n )); button=5; }
  if [ $((n % 2)) -eq 1 ]; then
    eval "$(xdotool getmouselocation --shell)"
    xdotool mousemove 1599 999 mousedown "$button" mousemove "$X" "$Y" mouseup "$button"
  fi
  for ((n = n / 2; n > 0; n--)); do xdotool click "$button" sleep 0.02; done
}

be_resize() { xdotool windowsize "$WID" "$1" "$2"; }

# The window's own pixels as the X server has them (no pointer).
be_capture() { import -silent -window "$WID" "ppm:$1"; }
