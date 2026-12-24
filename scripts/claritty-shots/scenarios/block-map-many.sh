# Ten thousand commands in a hundred thousand rows, and what the map of them costs.
#@option blocks.map="Auto"
#@option scrolling.history=100000
#@option debug.log_level="Trace"
. "$HERE/map-lib.sh"
blocks_start

# Marks of a shell that runs `true`, and `false` every now and then.
cat > "$HOME_DIR/many.sh" <<'END'
awk 'BEGIN {
  for (i = 1; i <= 10500; i++) {
    code = (i % 700 == 0 || (i > 6000 && i < 6400 && i % 7 == 0)) ? 1 : 0
    printf "\033]133;A\a$ \033]133;B\acommand %d\n\033]133;C;cmdline_url=command%%20%d\a", i, i
    for (j = 1; j < 10; j++) printf "output %d of %d\n", j, i
    printf "\033]133;D;%d\a", code
  }
}'
END
run_in_term "bash ~/many.sh"
wait_for_text 'output 9 of 10500'
sleep_ms 2500
mouse_move_cell 50 15
scroll 4
shot many                              # 01
sleep_ms 500
before=$(frames)
sleep_ms 3000
drawn=$(( $(frames) - before ))
log "still: $drawn frames in 3s"
[ "$drawn" -eq 0 ] || fail "the map drew $drawn frames"

key ctrl+shift+alt+Up ctrl+shift+alt+Up ctrl+shift+alt+Up
shot failed                            # 02
map_move $(( $(map_height) / 2 ))
shot card                              # 03
scroll 20
map_click 20
shot clicked                           # 04

# Output while scrolled up is what makes the map again and again.
mouse_move_cell 50 15
start_in_term "for i in {1..100}; do echo \$i; sleep 0.02; done"
sleep_ms 300
scroll 4
wait_for_prompt
shot after-output                      # 05

sed -n 's/.*Block map: \([0-9]* blocks in [0-9]* rows\) .* \([0-9]*\) us in total.*/\2 \1/p' "$STATE/alacritty.log" \
  | sort -n | awk '{ line[NR] = $0 } END { print "made " NR " times, median: " line[int((NR + 1) / 2)] ", longest: " line[NR] }' \
  | while read -r line; do log "$line"; done
grep -a -B1 'Block map: prepared' "$STATE/alacritty.log" | awk '
  /in total/ { made = 1 }
  /prepared in/ { if (!made) print $(NF - 1); made = 0 }' \
  | sort -n | awk '{ us[NR] = $1 } END { print "otherwise " NR " frames, median: " us[int((NR + 1) / 2)] " us, longest: " us[NR] " us" }' \
  | while read -r line; do log "$line"; done
