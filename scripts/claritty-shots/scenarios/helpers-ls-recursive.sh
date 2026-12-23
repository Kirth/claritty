# Headers in the output of `ls -R` say where names are, however far down.
. "$HERE/links.sh"
links_setup
printf 'other\n' > "$demo/src/README.md"
run_in_term 'ls -R'
# The same with blanks instead of tabs.
listing() { (cd "$demo" && LC_ALL=C.UTF-8 QUOTING_STYLE=shell-escape ls -RC -w "$GRID_COLS" -T 0); }
hover 90 25
shot none                              # 01

# The one that starts a line is in src.
line=$(listing | grep -n '^README.md' | cut -d: -f1)
[ -n "$line" ] || fail 'no README.md at the start of a line'
hover 3 "$line"
shot nested-file                       # 02
differ 01-none 02-nested-file
insert_link 3 "$line"
pasted "$demo/src/README.md"
nothing_ran
key ctrl+c
wait_for_prompt

header=$(listing | grep -n '^./src:$' | cut -d: -f1)
hover 3 "$header"
shot header                            # 03
click_link 3 "$header"
shot header-menu                       # 04
key Escape

# Much more than fits on the screen, scrolled back.
mkdir -p "$demo/many"
(cd "$demo/many" && for d in $(seq 100 139); do mkdir "$d"; touch "$d/file-"{1..200}.txt; done)
run_in_term 'clear'
run_in_term 'ls -R many'
mouse_move_cell 20 12
scroll 20
hover 3 12
shot scrolled                          # 05
hover 3 20
shot scrolled-other                    # 06
differ 05-scrolled 06-scrolled-other
