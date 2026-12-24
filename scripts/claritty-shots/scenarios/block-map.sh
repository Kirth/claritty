# The map of commands at the right edge: when it shows, and what the pointer does on it.
#@option blocks.map="Auto"
#@option debug.log_level="Trace"
. "$HERE/map-lib.sh"
blocks_start
map_commands
mouse_move_cell 50 15
sleep_ms 1700

# At the bottom it is as if there was no map.
shot auto-bottom                       # 01
msg_config 'blocks.map="Never"'
shot never-bottom                      # 02
same 01-auto-bottom 02-never-bottom
msg_config 'blocks.map="Auto"'

# It shows while scrolled up, without drawing anything as long as nothing happens.
scroll 30
shot scrolled                          # 03
[ "$(red_marks 03-scrolled | wc -l)" -ge 5 ] || fail 'failed commands are missing on the map'
sleep_ms 500
before=$(frames)
sleep_ms 3000
drawn=$(( $(frames) - before ))
log "scrolled up: $drawn frames in 3s"
[ "$drawn" -eq 0 ] || fail "the map drew $drawn frames"

# And for a moment after going back down.
key shift+End
sleep_ms 700
before=$(frames)
shot lingering                         # 04
differ 01-auto-bottom 04-lingering
sleep_ms 1500
drawn=$(( $(frames) - before ))
log "hiding: $drawn frames"
[ "$drawn" -eq 1 ] || fail "hiding the map took $drawn frames"
before=$(frames)
shot hidden                            # 05
same 01-auto-bottom 05-hidden
sleep_ms 2000
[ "$(frames)" -eq "$before" ] || fail 'frames were drawn with the map hidden'

# Jumping between failed commands.
key ctrl+shift+alt+Up
shot failed-1                          # 06
key ctrl+shift+alt+Up
shot failed-2                          # 07
key ctrl+shift+alt+Down
shot failed-3                          # 08
same 06-failed-1 08-failed-3
key ctrl+shift+alt+Up ctrl+shift+alt+Up ctrl+shift+alt+Up ctrl+shift+alt+Up ctrl+shift+alt+Up
shot failed-first                      # 09
key shift+End

# The card, and a click on the mark of that command.
sleep_ms 300
first=$(red_marks 03-scrolled | head -n1)
map_move "$first"
shot card                              # 10
sleep_ms 1700
before=$(frames)
shot card-stays                        # 11
same 10-card 11-card-stays
sleep_ms 1500
[ "$(frames)" -eq "$before" ] || fail 'a resting pointer causes frames'
be_button_down 1; be_button_up 1
sleep_ms 300
mouse_move_cell 50 15
shot clicked                           # 12
same 09-failed-first 12-clicked

# Dragging scrolls, and selects nothing. So does the wheel.
map_move $(( $(map_height) / 4 ))
mouse_down
map_move $(( $(map_height) / 2 ))
shot dragged                           # 13
differ 12-clicked 13-dragged
map_move $(( $(map_height) - 1 ))
sleep_ms 200
mouse_up
mouse_move_cell 50 15
sleep_ms 1800
shot dragged-to-bottom                 # 14
same 01-auto-bottom 14-dragged-to-bottom
scroll 2
map_move 40
scroll 4
mouse_move_cell 50 15
shot wheel                             # 15
key shift+End
scroll 6
shot wheel-expected                    # 16
same 15-wheel 16-wheel-expected
key shift+End

# A pointer resting where the map appears does not keep it there.
sleep_ms 1800
map_move 100
key shift+Page_Up
sleep_ms 300
key shift+End
sleep_ms 1900
shot resting-pointer                   # 17
same 01-auto-bottom 17-resting-pointer

# A command failing with its row out of view shows it as well.
mouse_move_cell 50 15
run_in_term "make test 50 2"
shot failed-out-of-view                # 18
sleep_ms 1800
shot failed-hidden                     # 19
differ 18-failed-out-of-view 19-failed-hidden

# Always. A running command is on it, and the terminal does not see clicks.
msg_config 'blocks.map="Always"'
shot always                            # 20
differ 19-failed-hidden 20-always
start_in_term "printf '\e[?1000h\e[?1006h'; seq 40; cat -v; printf '\e[?1000l\e[?1006l'"
sleep_ms 600
shot running                           # 21
map_click $(( $(map_height) - 5 ))
sleep_ms 300
[ "$(text_count '^[[<')" -eq 0 ] || fail 'the application got a click on the map'
click_cell 50 15
key Return
wait_for_text '^[[<'
key ctrl+c
wait_for_prompt
run_in_term "printf '\e[?1000l\e[?1006l'"

# Not on the alternate screen.
start_in_term "printf '\e[?1049h'; seq 5; sleep 3; printf '\e[?1049l'"
sleep_ms 500
shot alternate-screen                  # 22
msg_config 'blocks.map="Never"'
shot alternate-never                   # 23
same 22-alternate-screen 23-alternate-never
wait_for_prompt
msg_config 'blocks.map="Always"'

# Other sizes.
resize 60 20
shot small                             # 24
resize 26 12
shot narrow                            # 25
map_move 60
shot narrow-card                       # 26
mouse_move_cell 5 5
resize 110 34
msg_config 'blocks.map_width=2'
shot wide                              # 27
