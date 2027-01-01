# The history palette at scale factor 2.
#@size 80x24
#@scale 2
run() { wait_for_input; run_in_term "$1"; }
run "seq -f 'line %g' 1 30; false"
run 'ls -l'
wait_for_input
sleep_ms 300
key ctrl+shift+r
shot open                              # 01
type_text line
shot query                             # 02
click_cell 19 4
sleep_ms 200
shot chip-clicked                      # 03
"$HERE/compare" "$OUT_DIR/02-query.png" "$OUT_DIR/03-chip-clicked.png" >/dev/null && fail 'no menu opened'
key Escape
key Escape
close_terminal
