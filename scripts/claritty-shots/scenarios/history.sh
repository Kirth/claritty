# End to end: shell integration -> terminal -> history database -> `history`.
# The harness' rc file sets HISTCONTROL=ignoreboth, so a line with a leading
# space is read back from the screen; after `HISTCONTROL=` bash sends it itself.
run() { wait_for_input; run_in_term "$1"; }

run 'echo hello'
run 'false'
run 'cd /tmp'
run "printf 'one\\ntwo\\n'"
run ' echo from-screen'
run 'HISTCONTROL='
run ' echo from-shell'
run 'echo password=hunter2'
shot commands
close_terminal

log "history --json:"
claritty_history --json --limit 0 | tac >&2

history_expect 'map(.command) == $want' --argjson want '[
  "echo hello", "false", "cd /tmp", "printf '\''one\\ntwo\\n'\''", "HISTCONTROL=",
  "echo password=[REDACTED]"]'
history_expect 'map(.exit_code) == [0, 1, 0, 0, 0, 0]'
history_expect 'map(.cwd) == [$demo, $demo, $demo, "/tmp", "/tmp", "/tmp"]' --arg demo "$demo"
history_expect 'all(.host != null and .host != "")'
history_expect 'map(.session_id) | unique | length == 1'
history_expect 'map(.block_id) | . == (sort | unique)'

# Captured output of the command with this text.
output_of() {
  local id
  id=$(claritty_history --json --limit 0 \
    | jq -r --arg c "$1" 'select(.command == $c) | .id')
  claritty_history --json --output "$id" | jq -c .output
}
expect_output() {
  local got; got=$(output_of "$1")
  log "output of $1: $got"
  [ "$got" = "$2" ] || fail "output of '$1' is $got, expected $2"
}
# Output keeps the line end of every line.
expect_output 'echo hello' '"hello\n"'
expect_output "printf 'one\\ntwo\\n'" '"one\ntwo\n"'
expect_output 'echo password=[REDACTED]' '"password=[REDACTED]\n"'

db=$HOME_DIR/.local/state/claritty/history.db
[ -s "$db" ] || fail "no database at $db"
for secret in hunter2 from-screen from-shell; do
  ! grep -aqF "$secret" "$db"* || fail "'$secret' is in the database"
done
! grep -qF hunter2 "$STATE/alacritty.log" || fail "the secret is in the log"
[ "$(stat -c %a "$db")" = 600 ] || fail "database mode is $(stat -c %a "$db")"

# `history` finds the database the way the terminal does: in its configuration file.
for file in "$db"*; do mv "$file" "$STATE/moved.db${file#"$db"}"; done
mkdir -p "$HOME_DIR/.config/alacritty"
printf "[history]\npath = '%s'\n" "$STATE/moved.db" > "$HOME_DIR/.config/alacritty/alacritty.toml"
history_expect 'length == 6'
[ ! -e "$db" ] || fail "$db was created"
printf "[history]\npath = '%s'\n" "$STATE/none.db" > "$STATE/other.toml"
found() { env -i HOME="$HOME_DIR" "$bin" --config-file "$STATE/other.toml" history --json "$@" | wc -l; }
[ "$(found)" = 0 ] || fail "--config-file is ignored"
[ "$(found --db "$STATE/moved.db")" = 6 ] || fail "--db is ignored"
printf 'broken' > "$STATE/other.toml"
! env -i HOME="$HOME_DIR" "$bin" --config-file "$STATE/other.toml" history 2>/dev/null \
  || fail "a broken configuration file is ignored"
