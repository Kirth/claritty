# State of the repository in the bar, as commands change it.
#@size 100x12
#@option debug.log_level="Trace"
#@option status_bar.enabled=true
. "$HERE/status-bar-lib.sh"
bar_repository project
bar_setup
git_runs() { grep -ac 'git status took' "$STATE/alacritty.log"; }

run_in_term 'cd ~/project; clear'
sleep_ms 600
shot ahead                             # 01
run_in_term 'echo x > a; echo x > new; clear'
sleep_ms 600
shot changed                           # 02
differ 01-ahead 02-changed

# Nothing looks at it while nothing happens.
before=$(git_runs) drawn=$(frames)
[ "$before" -gt 0 ] || fail 'git did not run'
sleep_ms 3000
[ "$(git_runs)" = "$before" ] || fail 'git ran while nothing happened'
[ "$(frames)" = "$drawn" ] || fail "$(( $(frames) - drawn )) frames were drawn while nothing happened"

export GIT_CONFIG_GLOBAL=/dev/null
run_in_term 'git checkout -q -f; rm new; git checkout -q --detach; clear'
sleep_ms 600
shot detached                          # 03
run_in_term 'git worktree add -q -b topic ../tree; cd ../tree; clear'
sleep_ms 600
shot worktree                          # 04
run_in_term 'cd /; clear'
sleep_ms 600
shot no-repository                     # 05

# A repository that takes too long: the branch is there, what it said before is not repeated.
printf '#!%s\nsleep 5\n' "$(command -v bash)" > "$STATE/bin/git"
chmod +x "$STATE/bin/git"
run_in_term 'cd ~/project; clear'
sleep_ms 900
shot slow                              # 06
grep -aq 'git status took .*finished: false' "$STATE/alacritty.log" || fail 'git was not stopped'
before=$(git_runs)
run_in_term 'true; clear'
sleep_ms 600
[ "$(git_runs)" = "$before" ] || fail 'git ran again right after it was too slow'
