# A running command: the timer changes once per second, and that is the only
# reason to draw. An idle terminal does not draw at all.
#@option debug.log_level="Trace"
. "$HERE/blocks-lib.sh"
blocks_start

# Errors of egui's painter are only logged at this level. It checks for ones that others left
# behind as well.
run_in_term "true"
! grep -a 'GL_[A-Z_]* .*Painter\|ERROR' "$STATE/alacritty.log" || fail "an error was logged"

run_in_term "echo 'a finished command'"
sleep_ms 500
before=$(frames)
sleep_ms 3000
drawn=$(( $(frames) - before ))
log "idle: $drawn frames in 3s"
[ "$drawn" -eq 0 ] || fail "an idle terminal drew $drawn frames"

start_in_term "sleep 30"
sleep_ms 2400
shot running                           # 01
before=$(frames)
sleep_ms 5000
drawn=$(( $(frames) - before ))
log "running: $drawn frames in 5s"
[ "$drawn" -ge 4 ] && [ "$drawn" -le 6 ] || fail "the timer drew $drawn frames in 5s"

# Scrolled out of view the timer stops.
key ctrl+c
wait_for_prompt
run_in_term "seq 100"
start_in_term "sleep 20"
key shift+Page_Up
sleep_ms 1500
before=$(frames)
sleep_ms 3000
drawn=$(( $(frames) - before ))
log "running, out of view: $drawn frames in 3s"
[ "$drawn" -eq 0 ] || fail "a timer out of view drew $drawn frames"
key ctrl+c
wait_for_prompt
shot interrupted                       # 02
