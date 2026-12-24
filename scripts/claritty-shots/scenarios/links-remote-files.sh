# Links in the output of a shell two hosts away with access to the files: facts, opening, saving, and
# conflicts.
#@size 120x30
#@option status_bar.enabled=true
#@option scopes.remote_motd=false
#@option production.hosts=["prod-*"]
. "$HERE/remote-lib.sh"
links_files
remote_hosts jump-1 host2 prod-1
CONNECTIONS=$HOME_DIR/hosts/connections
{ printf '#!%s\n' "$(command -v bash)"; printf 'echo "$1" > %q\n' "$STATE/opened"; } | program "$STATE/bin/xdg-open"
{ printf '#!%s\n' "$(command -v bash)"; printf 'printf "%%s\\n" "$*" >> %q\n' "$STATE/notified"; } \
  | program "$STATE/bin/notify-send"
run "PS1=\${PS1/'\\w'/'\\W'}"
run 'clear'

# open_there TEXT COMMAND: double click a file in the output. Sets COPY.
open_there() {
  rm -f "$STATE/opened"
  find_output "$1" "$2"
  hover $((COL + 1)) "$ROW"
  sleep_ms 900
  double_click_cell $((COL + 1)) "$ROW"
  wait_until "$1 to open" test -s "$STATE/opened"
  COPY=$(cat "$STATE/opened")
  mouse_move_cell 100 20
}
answer() { key ctrl+shift+a; sleep_ms 500; key "$1"; }

enter jump-1
enter host2
THERE=$(remote_home host2)/demo
run 'cat docs/notes.txt; echo README.md gone.txt docs'
hover 90 25
shot none                              # 01
[ "$(grep -c '^ ' "$CONNECTIONS")" = 0 ] || fail 'connected without a reason'
run 'clear'
LS='ls -lgo --time-style=long-iso'
run "$LS"
find_output README.md "$LS"
hover $((COL + 1)) "$ROW"
sleep_ms 1500
shot card                              # 02
[ "$(grep '^ ' "$CONNECTIONS")" = $' jump-1\n host2' ] || fail "connections: $(cat "$CONNECTIONS")"
open_menu $((COL + 1)) "$ROW"
sleep_ms 200
shot menu                              # 03
key Escape
# Names that no helper read are links if they exist.
run 'clear'
run 'echo README.md gone.txt docs'
hover 2 1
sleep_ms 900
shot name                              # 04
differ 01-none 04-name
hover 12 1
sleep_ms 600
shot no-such-name                      # 05
hover 20 1
sleep_ms 600
shot directory                         # 06
differ 05-no-such-name 06-directory

run 'clear'
run "$LS"
open_there README.md "$LS"
[ "$(cat "$COPY")" = "$(cat "$THERE/README.md")" ] || fail 'the copy is something else'
echo 'saved here' > "$COPY"
has "$THERE/README.md" 'saved here'
sleep_ms 300
shot uploaded                          # 07

# Somebody else was faster.
printf 'somebody else\nwas here\n' > "$THERE/README.md"
echo 'my version' > "$COPY"
wait_until 'a notification' grep -q 'README.md was not uploaded' "$STATE/notified"
sleep_ms 5500
shot conflict                          # 08
# What is typed at the prompt is no answer.
run 'echo do so'
has "$THERE/README.md" $'somebody else\nwas here'
answer d
sleep_ms 500
shot diff                              # 09
key Escape
sleep_ms 300
key o
has "$THERE/README.md" 'my version'
sleep_ms 300
shot overwritten                       # 10

echo 'theirs again' > "$THERE/README.md"
echo 'mine again' > "$COPY"
sleep_ms 1500
answer s
wait_until 'a file next to it' compgen -G "$THERE/README.md.claritty-*" > /dev/null
sleep_ms 500
has "$THERE/README.md" 'theirs again'
[ "$(cat "$THERE"/README.md.claritty-*)" = 'mine again' ] || fail 'the other file has something else'
shot beside                            # 11
[ -z "$(ls -A "$THERE" | grep '^\.claritty')" ] || fail 'there are files left over'

# In production every upload is confirmed.
run 'exit'
run 'exit'
run 'clear'
enter prod-1
THERE=$(remote_home prod-1)/demo
run "$LS"
open_there README.md "$LS"
echo 'for production' > "$COPY"
sleep_ms 6000
shot production                        # 12
key Return
wait_for_input
sleep_ms 500
[ "$(cat "$THERE/README.md")" != 'for production' ] || fail 'uploaded without a confirmation'
answer Return
has "$THERE/README.md" 'for production'
sleep_ms 300
shot production-uploaded               # 13

# There is no way to make another connection.
run 'exit'
run 'clear'
touch "$HOME_DIR/hosts/down"
sleep_ms 500
enter jump-1
run "$LS"
find_output README.md "$LS"
hover $((COL + 1)) "$ROW"
sleep_ms 1500
shot no-access                         # 14
