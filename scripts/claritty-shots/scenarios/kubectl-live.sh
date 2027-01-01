# The card of a resource: what the output says, then what the cluster says.
#@size 120x30
. "$HERE/kube-lib.sh"
kube_setup
run 'kubectl get pods'
sleep_ms 1000
live_is 0
touch "$HOME_DIR/slow"
at_kubectl web-5b1e 'get pods'
hover $((COL + 2)) "$ROW"
sleep_ms 400
shot loading                           # 01
wait_until 'an answer' test "$(live_calls)" -ge 1
sleep_ms 1800
shot differs                           # 02
differ 01-loading 02-differs
live_is 2
# For a few seconds nothing is asked again.
hover 110 25
hover $((COL + 2)) "$ROW"
sleep_ms 800
live_is 2
rm "$HOME_DIR/slow"
at_kubectl web-7d9f 'get pods'
hover $((COL + 2)) "$ROW"
sleep_ms 1500
shot same                              # 03
# Passing over it is no reason to ask.
before=$(live_calls)
for row in 2 3 6 7 8; do mouse_move_cell 3 "$row"; sleep_ms 100; done
hover 110 25
sleep_ms 600
live_is "$before"
touch "$HOME_DIR/broken"
at_kubectl api-0 'get pods'
hover $((COL + 2)) "$ROW"
sleep_ms 1200
shot failed                            # 04
after=$(live_calls)
at_kubectl load-x 'get pods'
hover $((COL + 2)) "$ROW"
sleep_ms 1200
shot left-alone                        # 05
live_is "$after"
