# A command that still prints rows, with its table open.
. "$HERE/links.sh"
. "$HERE/table-lib.sh"
tables
cat > "$HOME_DIR/tables/slow" <<'SLOW'
printf '%-10s %6s  %s\n' NAME SIZE AGE
for i in 1 2 3; do printf '%-10s %6s  %s\n' "web-$i" "$((i * 7 % 5))M" "${i}m"; done
touch ~/first
while [ ! -e ~/go ]; do sleep 0.1; done
for i in $(seq 4 60); do printf '%-10s %6s  %s\n' "web-$i" "$((i * 37 % 101))M" "${i}m"; done
touch ~/second
while [ ! -e ~/stop ]; do sleep 0.1; done
SLOW
start_in_term 'bash ~/tables/slow'
wait_until 'the first rows' test -e "$HOME_DIR/first"
mouse_move_cell 45 0
sleep_ms 400
shot button                            # 01
toggle_table
shot three                             # 02
key Right Right ctrl+s
type_filter '-web-2'
key Down
sleep_ms 200
shot sorted                            # 03
touch "$HOME_DIR/go"
wait_until 'more rows' test -e "$HOME_DIR/second"
sleep_ms 500
shot more                              # 04
differ 03-sorted 04-more
key End
sleep_ms 200
shot last                              # 05
touch "$HOME_DIR/stop"
sleep_ms 500
shot finished                          # 06
key Escape Escape
wait_for_prompt
