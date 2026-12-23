# The card of a hovered link: its place at the edges, and everything that hides it.
. "$HERE/links.sh"
links_setup
run_in_term 'clear; seq 40; printf "%90s\n" README.md docs; printf "%s\n" README.md'
hover 40 5
shot none                              # 01

# Printed right-aligned to column 90, so close to both edges.
hover 86 26
shot flipped-above                     # 02
hover 88 27
shot flipped-directory                 # 03
hover 3 28
shot flipped-bottom                    # 04
differ 01-none 04-flipped-bottom

# A resting pointer with a card draws nothing.
ticks() { awk '{ print $14 + $15 }' "/proc/$ALACRITTY_PID/stat"; }
before=$(ticks); sleep_ms 2000; after=$(ticks)
log "$((after - before)) ticks of CPU time in 2s"
[ $((after - before)) -le 3 ] || fail 'redraws while idle'

# Typing hides the card, but not the underline.
hover 3 28
type_text 'x'
shot typed                             # 05
differ 04-flipped-bottom 05-typed
key BackSpace
sleep_ms 600
shot stays-hidden                      # 06
differ 04-flipped-bottom 06-stays-hidden

# Scrolling moves the text away from the pointer.
hover 40 5
hover 3 28
scroll 2
shot scrolled                          # 07
scroll -2
hover 40 5
shot back                              # 08
same 01-none 08-back
