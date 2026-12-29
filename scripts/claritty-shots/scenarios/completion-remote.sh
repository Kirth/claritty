# The list of paths at the prompt of a shell two hosts away.
#@size 120x30
#@option completion.paths=true
#@option status_bar.enabled=true
#@option scopes.remote_motd=false
. "$HERE/completion-lib.sh"
. "$HERE/remote-lib.sh"
links_files
remote_hosts jump-1 host2
CONNECTIONS=$HOME_DIR/hosts/connections
run "PS1=\${PS1/'\\w'/'\\W'}"
run 'clear'
enter jump-1
enter host2
THERE=$(remote_home host2)/demo
mkdir "$THERE/only-there" "$THERE/only-there/in side"
printf 'x\n' > "$THERE/only-there/in side/it's.txt"
[ "$(grep -c '^ ' "$CONNECTIONS")" = 0 ] || fail 'connected without a reason'

wait_for_input
type_text 'cat only'
sleep_ms 2500
shot open                              # 01
[ "$(grep '^ ' "$CONNECTIONS")" = $' jump-1\n host2' ] || fail "connections: $(cat "$CONNECTIONS")"
key Tab
pasted 'cat only-there/'
sleep_ms 1000
key Tab
pasted 'cat only-there/in\ side/'
sleep_ms 1000
shot deeper                            # 02
key Tab
pasted "cat only-there/in\\ side/it\\'s.txt"
nothing_ran
key ctrl+u
type_text 'cd ~/'
sleep_ms 1000
shot home                              # 03
key ctrl+u

# Without a connection there is no list, and nobody keeps trying.
run 'exit'
run 'exit'
run 'clear'
touch "$HOME_DIR/hosts/down"
sleep_ms 500
: > "$CONNECTIONS"
run 'ssh jump-1'
run 'clear'
type_text 'cat de'
sleep_ms 1500
shot no-access                         # 04
type_text 'm'
sleep_ms 1000
key BackSpace
sleep_ms 1000
[ "$(grep -c '^ ' "$CONNECTIONS")" -le 2 ] || fail "tried again: $(cat "$CONNECTIONS")"
