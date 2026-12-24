# Commands that finish while the palette is open appear in it, below the same selection. Otherwise
# the open palette does not draw anything.
#@size 110x34
#@option debug.log_level="Trace"
. "$HERE/blocks-lib.sh"
run() { wait_for_input; run_in_term "$1"; }
run 'echo first'
run 'echo second'
run 'echo third'
run 'seq 3'

wait_for_input
start_in_term 'sleep 4; echo slow'
key ctrl+shift+r
key Down Down
shot open                              # 01
sleep_ms 1000
before=$(frames)
sleep_ms 1000
drawn=$(( $(frames) - before ))
log "idle: $drawn frames in 1s"
# Of the running command behind the palette.
[ "$drawn" -le 2 ] || fail "the open palette drew $drawn frames in 1s"
wait_for_prompt
sleep_ms 400
shot finished                          # 02

# Still the same command.
seen=$(text_count 'echo second')
key Return
wait_for_text 'echo second' $((seen + 1))
shot pasted                            # 03
key ctrl+u

# An empty list fills up as well.
start_in_term 'sleep 3; echo xyzzy'
key ctrl+shift+r
type_text 'xyzzy'
shot nothing                           # 04
wait_for_prompt
sleep_ms 400
shot something                         # 05
! "$HERE/compare" "$OUT_DIR/04-nothing.png" "$OUT_DIR/05-something.png" >/dev/null \
  || fail 'the new command did not appear'
sleep_ms 500
before=$(frames)
sleep_ms 3000
[ "$(frames)" = "$before" ] || fail 'the idle palette draws frames'
key Escape
