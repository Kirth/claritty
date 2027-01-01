# An image behind the text does not make frames damage more of the window than without one.
#@option debug.log_level="Trace"
#@option debug.highlight_damage=true
#@option cursor.blink_interval=200
#@option cursor.blink_timeout=0
. "$HERE/blocks-lib.sh"
. "$HERE/background-image-lib.sh"
blocks_start
test_image "$HOME_DIR/image.png" 640 320
run_in_term 'ls -l'

# When it shows, everything changes.
since
option 'window.background_image.path="~/image.png"'
[ "$(damaged)" -ge 1000 ] || fail 'the image damaged only a part of the window'

# Nothing is drawn while nothing happens.
sleep_ms 1500
since
sleep_ms 1500
! tail -n "+$((LOG_LINES + 1))" "$STATE/alacritty.log" | grep -aq 'Frame damage: ' || fail 'drawn without a reason'

# A character is a row or two, out of 30.
since
type_text x
sleep_ms 300
at_most 'typing' 80
shot typing
key ctrl+u

# The cursor is a cell, with some around it.
option 'cursor.style={shape="Block",blinking="Always"}'
sleep_ms 1500
since
sleep_ms 1500
at_most 'blinking cursor' 10
[ "$(tail -n "+$((LOG_LINES + 1))" "$STATE/alacritty.log" | grep -ac 'Frame damage: ')" -ge 4 ] \
  || fail 'the cursor does not blink'
