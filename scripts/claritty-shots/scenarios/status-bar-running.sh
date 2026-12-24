# A running command in the bar: time, usual time, notifications, and what it all costs.
#@size 110x12
#@option debug.log_level="Trace"
#@option debug.highlight_damage=true
#@option status_bar.enabled=true
#@option status_bar.notify_after=2
#@option keyboard.bindings=[{key="F9",action="NotifyWhenDone"}]
. "$HERE/status-bar-lib.sh"
bar_setup

run_in_term 'true'
sleep_ms 700
before=$(frames)
sleep_ms 3000
drawn=$(( $(frames) - before ))
[ "$drawn" -eq 0 ] || fail "an idle terminal drew $drawn frames"

# Three runs say how long it takes. Nobody has to be told, as the window has the focus.
for i in 1 2 3; do run_in_term 'sleep 2.4'; done
sleep_ms 400
[ ! -e "$STATE/notifications" ] || fail 'there was a notification for the focused window'

run_in_term clear
start_in_term 'sleep 2.4'
sleep_ms 1300
shot usual                             # 01
wait_for_prompt

start_in_term 'sleep 30'
sleep_ms 2500
before=$(frames)
since
sleep_ms 5000
drawn=$(( $(frames) - before ))
log "running: $drawn frames in 5s"
[ "$drawn" -ge 4 ] && [ "$drawn" -le 6 ] || fail "the timer drew $drawn frames in 5s"
at_most 'timer' 25
shot timer                             # 02
key ctrl+c
wait_for_prompt

# Asked for with the key, though the window has the focus.
start_in_term 'sleep 1.8; echo secret output; false # <b> --password=hunter2'
sleep_ms 600
key F9
sleep_ms 200
shot notify                            # 03
wait_for_prompt
wait_until 'a notification' notified 'Command failed with exit status 1'
notified 'sleep 1.8; echo secret output; false # &lt;b&gt;' || fail 'the command is not in the notification'
! notified hunter2 || fail 'the notification has a password'
! grep -aqx 'secret output' "$STATE/notifications" || fail 'the notification has output'

# A long command, while nobody is looking.
rm "$STATE/notifications"
start_in_term 'sleep 2.6'
sleep_ms 400
if [ "$BACKEND" = x11 ]; then
  xdotool windowfocus "$(xwininfo -root | awk '/Window id/ { print $4 }')"
else
  swaymsg -q '[app_id=claritty-shots] move scratchpad'
fi
wait_until 'a notification' notified 'Command succeeded'
notified 'sleep 2.6' || fail 'the command is not in the notification'
log "$(grep -a 'Status bar prepared' "$STATE/alacritty.log" | sed 's/.* in \([0-9]*\) ns.*/\1/' | sort -n \
  | awk '{ t[NR] = $1 } END { printf "prepare: median %d ns, 95%% %d ns, max %d ns, %d frames", t[int((NR + 1) / 2)], t[int(NR * 0.95)], t[NR], NR }')"
