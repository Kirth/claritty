# Compares frames after partial damage with the same ones after damaging the whole window. Sourced after
# `links.sh`.

full_damage() {
  local socket; socket=$(ls "$XDG_RUNTIME_DIR"/Alacritty-*.sock | head -n1)
  "$bin" msg --socket "$socket" config -w -1 "debug.full_overlay_damage=$1" || fail 'no answer'
}
complete() {
  local name
  # The stripe of a command that just finished glows for a moment.
  sleep_ms 1000
  shot "$1"; name=$(printf '%02d' "$SHOT_NO")-$1
  full_damage true
  shot "$1-full"
  full_damage false
  same "$name" "$(printf '%02d' "$SHOT_NO")-$1-full"
}
