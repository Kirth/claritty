# [history] changed while the terminal is running, through `msg config`.
run() { wait_for_input; run_in_term "$1"; }
# The IPC client does not wait for the terminal to apply the change.
msg_config() { run "$bin msg config $*"; sleep_ms 500; }

run 'echo before'
msg_config "history.enabled=false"
run 'echo while-disabled'
msg_config "--reset"
msg_config "history.max_output_bytes=0"
run 'echo without-output'
msg_config "--reset"
# Global options restart the writer; the broken pattern is only skipped.
msg_config "-w -1 'history.redact=[\"(\", \"zebra[0-9]+\"]'"
run 'echo zebra42'
shot reload
close_terminal

log "history --json:"
claritty_history --json --limit 0 | tac >&2

history_expect 'map(.command | select(contains(" msg config") | not)) == $want' \
  --argjson want '["echo before", "echo without-output", "echo [REDACTED]"]'
history_expect 'map(select(.command == "echo before"))[0].total_lines == 1'
history_expect 'map(select(.command == "echo without-output"))[0].total_lines == 0'
history_expect 'map(.session_id) | unique | length == 1'
grep -q 'Ignoring invalid history redaction pattern' "$STATE/alacritty.log" \
  || fail "no warning about the invalid pattern"
