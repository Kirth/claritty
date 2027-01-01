# Shared by the background-image* scenarios. Sourced after `links.sh`.

# test_image FILE WIDTH HEIGHT: every corner has its own color, and there is a circle in the middle,
# so that a wrong position, scale or orientation shows.
test_image() {
  local right=$(($2 - 1)) bottom=$(($3 - 1)) radius=$(($3 / 5))
  magick -size "$2x$3" xc: \
    -sparse-color bilinear "0,0 #ff0000 $right,0 #00ff00 0,$bottom #0000ff $right,$bottom #ffff00" \
    -fill none -stroke white -strokewidth 6 \
    -draw "circle $(($2 / 2)),$(($3 / 2)) $(($2 / 2)),$(($3 / 2 - radius))" \
    -depth 8 "$1" || fail "cannot write $1"
}

# option KEY=VALUE...: change the configuration of the running terminal, and give the image time to
# load. The client does not wait for either.
option() {
  local socket; socket=$(ls "$XDG_RUNTIME_DIR"/Alacritty-*.sock | head -n1)
  log "option $*"
  "$bin" msg --socket "$socket" config -w -1 "$@" || fail 'no answer'
  sleep_ms "${LOAD_MS:-600}"
}

# last_shot: file of the last shot.
last_shot() { ls "$OUT_DIR/$(printf '%02d' "$SHOT_NO")"-*.png; }

# pixel_is X Y R G B [TOLERANCE]: check a pixel of the last shot. Negative positions are from the
# right or the bottom.
pixel_is() {
  local x=$1 y=$2 r g b tolerance=${6:-4}
  [ "$x" -ge 0 ] || x=$((WIN_W + x))
  [ "$y" -ge 0 ] || y=$((WIN_H + y))
  read -r r g b < <(magick "$(last_shot)" -depth 8 -crop "1x1+$x+$y" +repage rgb:- | od -An -tu1)
  [ $((r - $3)) -le "$tolerance" ] && [ $(($3 - r)) -le "$tolerance" ] \
    && [ $((g - $4)) -le "$tolerance" ] && [ $(($4 - g)) -le "$tolerance" ] \
    && [ $((b - $5)) -le "$tolerance" ] && [ $(($5 - b)) -le "$tolerance" ] \
    || fail "pixel $x,$y of $(basename "$(last_shot)") is $r $g $b, not $3 $4 $5"
}

# corners_are COLOR COLOR COLOR COLOR: top left, top right, bottom left and bottom right of the
# window, each as `R G B`.
corners_are() {
  # shellcheck disable=SC2086
  { pixel_is 0 0 $1; pixel_is -1 0 $2; pixel_is 0 -1 $3; pixel_is -1 -1 $4; }
}
