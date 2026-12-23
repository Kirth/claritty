# A database which cannot be opened must not keep the terminal from working.
#@option history.path="/dev/null/history.db"
run_in_term "echo still-''works"
wait_for_text still-works
shot warning
grep -q 'Command history is unavailable' "$STATE/alacritty.log" || fail "no warning"
close_terminal
