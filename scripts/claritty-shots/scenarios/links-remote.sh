# Links in the output of a shell on another machine, without access to its files.
#@option links.remote_files=false
#@option scopes.remote_motd=false
. "$HERE/remote-lib.sh"
links_files
remote_hosts jump-1 host2
run "PS1=\${PS1/'\\w'/'\\W'}"
run 'clear'
enter jump-1
run 'ls'
hover 90 25
shot none                              # 01
find_output README.md "ls -C -w $GRID_COLS"
README=$COL
hover $((README + 1)) "$ROW"
shot unverified                        # 02
differ 01-none 02-unverified
open_menu $((README + 1)) "$ROW"
sleep_ms 200
shot menu                              # 03
key Escape
nothing_ran

run 'clear'
LS='ls -lgo --time-style=long-iso'
run "$LS"
find_output Cargo.toml "$LS"
hover $((COL + 1)) "$ROW"
sleep_ms 300
shot listed                            # 04
open_menu $((COL + 1)) "$ROW"
sleep_ms 200
shot listed-menu                       # 05
# The editor over there gets the path.
PROMPTS_SEEN=$(prompt_count)
key e
wait_for_prompt
[ "$(cat "$HOME_DIR/hosts/edited")" = 'jump-1|Cargo.toml|' ] || fail "edited $(cat "$HOME_DIR/hosts/edited")"
wait_for_input
find_output docs "$LS"
double_click_link $((COL + 1)) "$ROW"
wait_for_prompt
run 'pwd > ~/cwd'
[ "$(cat "$(remote_home jump-1)/cwd")" = "$(remote_home jump-1)/demo/docs" ] || fail 'not in docs there'

# Behind typed text nothing runs.
wait_for_input
type_text 'echo '
find_output build.sh "$LS"
open_menu $((COL + 1)) "$ROW"
sleep_ms 200
key e
pasted 'build.sh'
nothing_ran
key ctrl+c
wait_for_prompt

# On to the next host: the paths above are not those of the prompt.
run 'ssh host2'
wait_for_input
sleep_ms 500
find_output Cargo.toml "$LS"
hover 90 25
shot elsewhere-none                    # 06
open_menu $((COL + 1)) "$ROW"
sleep_ms 200
shot elsewhere                         # 07
differ 06-elsewhere-none 07-elsewhere
# Neither of these is in the menu.
key e l
sleep_ms 300
nothing_ran
key Escape
run 'exit'

# And on this one.
run 'exit'
wait_for_input
hover 90 25
shot left-none                         # 08
open_menu $((COL + 1)) "$ROW"
sleep_ms 200
shot left                              # 09
differ 08-left-none 09-left
key Escape
# None of this made a connection of its own.
[ "$(sort -u "$HOME_DIR/hosts/connections")" = $'1 host2\n1 jump-1' ] || fail 'there were other connections'
