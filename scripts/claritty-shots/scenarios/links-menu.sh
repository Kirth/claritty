# The menu of each kind of link, its placement, and everything that closes it.
#@option env.EDITOR="nvim"
#@option env.VISUAL=""
. "$HERE/links.sh"
links_setup
LS='ls -lgo --time-style=long-iso'
run_in_term "$LS"
hover 90 25
shot none                              # 01
find_output docs "$LS"
click_link $((COL + 1)) "$ROW"
shot directory                         # 02
key Down Down
shot directory-third                   # 03
key Escape
hover 90 25
shot closed                            # 04
same 01-none 04-closed

find_output README.md "$LS"
click_link $((COL + 1)) "$ROW"
shot file                              # 05
click_cell 90 25
shot click-elsewhere                   # 06
same 01-none 06-click-elsewhere

find_output build.sh "$LS"
click_link $((COL + 1)) "$ROW"
shot executable                        # 07
key Escape
nothing_ran

run_in_term 'clear; printf "%s\n" "error[E0308]: mismatched types" "  --> src/main.rs:2:5"'
click_link 10 1
shot file-line                         # 08
key Escape

# At the right and bottom edges, then scrolling.
run_in_term 'clear; seq 40; printf "%90s\n" README.md docs'
click_link 86 28
shot flipped                           # 09
mouse_move_cell 10 5
scroll 2
shot scrolled                          # 10
scroll -2
hover 10 5
shot scrolled-back                     # 11
differ 09-flipped 11-scrolled-back
