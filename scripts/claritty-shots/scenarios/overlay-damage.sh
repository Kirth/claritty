# What the compositor is told about a frame: decorations of blocks that stay as they are do not
# count, though they are next to every command. `highlight_damage` logs it, and paints it over.
#@option debug.log_level="Trace"
#@option debug.highlight_damage=true
. "$HERE/blocks-lib.sh"
blocks_start

for i in 1 2 3; do
  run_in_term "ls missing"
  run_in_term "ls -l"
done
mouse_move_cell 90 28
sleep_ms 500

# A character is a row or two, out of 30.
since
type_text x
sleep_ms 300
at_most 'typing' 80
shot typing                            # 01
key ctrl+u

# Only the chip with the time.
start_in_term 'sleep 30'
sleep_ms 2500
since
sleep_ms 2200
at_most 'timer' 20
shot timer                             # 02
key ctrl+c
wait_for_prompt

# Only the buttons, when they appear and when they disappear.
sleep_ms 300
since
mouse_move_cell 40 0
sleep_ms 300
at_most 'buttons' 60
shot buttons                           # 03
since
mouse_move_cell 90 28
sleep_ms 300
at_most 'no buttons' 60

# This does cover the window.
since
key ctrl+shift+r
sleep_ms 500
[ "$(damaged)" -ge 900 ] || fail 'opening the palette damaged only a part of the window'
