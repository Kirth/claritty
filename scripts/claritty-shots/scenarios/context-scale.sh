# Context rows at scale factor 2, which only the Wayland backend can set here. X11 stays at 1.
#@size 70x16
#@option prompt.managed=true
#@option blocks.context_rows=true
. "$HERE/context.sh"
[ "$BACKEND" != wayland ] || swaymsg -q output HEADLESS-1 scale 2
sleep_ms 300
context_files
run 'cd ~/demo'
run 'clear'
run 'ls missing'
run 'cd ~/other'
run 'export KUBECONFIG=~/prod.yaml AWS_PROFILE=staging'
wait_for_input
shot rows
