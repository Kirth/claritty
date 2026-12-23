# Alacritty's default padding of 0: the stripe is on the edge of the text.
#@size 80x14
#@option window.padding={x=0,y=0}
. "$HERE/blocks-lib.sh"
PAD_X=0 PAD_Y=0
update_geometry
blocks_start

run_in_term "ls -l"
run_in_term "ls missing"
run_in_term "echo WWWWWWWWWW; echo MMMMMMMMM"
shot stripes                           # 01
run_in_term "seq -f 'row %g' 30"
shot header                            # 02
