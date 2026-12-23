# Scale factor 2, which only the Wayland backend can set. X11 stays at 1.
#@size 70x14
. "$HERE/blocks-lib.sh"
[ "$BACKEND" != wayland ] || swaymsg -q output HEADLESS-1 scale 2
sleep_ms 300
blocks_start

run_in_term "ls -l"
run_in_term "ls missing"
shot stripes                           # 01
run_in_term "seq -f 'row %g' 30"
shot header                            # 02
