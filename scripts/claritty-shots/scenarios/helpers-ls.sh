# Names in the output of `ls` are links into the directory that was listed, with a card.
. "$HERE/links.sh"
links_setup
printf 'notes\n' > "$demo/docs/notes.txt"
printf 'other\n' > "$demo/src/README.md"
ln -s gone "$demo/broken"
find "$demo" -exec touch -h -d '2026-01-02 03:04:05' {} +
run_in_term "alias ll='ls -l' la='ls -A'; clear"

# find_screen TEXT COMMAND: like find_output, for a grid as wide as this terminal.
find_screen() { find_output "$1" "$2 -C -w $GRID_COLS -T 0"; }

LS='ls'
run_in_term "$LS"
hover 90 20
shot none                              # 01
find_screen README.md "$LS"
hover $((COL + 2)) "$ROW"
shot file                              # 02
differ 01-none 02-file
find_screen docs "$LS"
hover $((COL + 1)) "$ROW"
shot directory                         # 03
find_screen "'Meeting Notes.txt'" "$LS"
hover $((COL + 10)) "$ROW"
shot quoted                            # 04
differ 01-none 04-quoted
find_screen docs "$LS"
click_link $((COL + 1)) "$ROW"
shot directory-menu                    # 05
key Escape
hover 90 20
shot closed                            # 06
same 01-none 06-closed

find_screen "'my files'" "$LS"
hold ctrl click_link $((COL + 3)) "$ROW"
pasted "cd '$demo/my files'"
shot cd-at-prompt                      # 07
nothing_ran
key ctrl+c
wait_for_prompt

# README.md is in both directories. This has to be the one that was listed.
run_in_term 'clear'
run_in_term 'ls src/'
find_screen README.md 'ls src/'
insert_link $((COL + 2)) "$ROW"
pasted "$demo/src/README.md"
shot below-argument                    # 08
nothing_ran
key ctrl+c
wait_for_prompt

# The long format through an alias, with both sides of symbolic links.
run_in_term 'clear'
run_in_term 'll'
LS='ls -l'
find_output 'LINK.md' "$LS"
hover $((COL + 2)) "$ROW"
shot long-symlink                      # 09
hover $((COL + 13)) "$ROW"
shot long-target                       # 10
differ 09-long-symlink 10-long-target
find_output 'broken' "$LS"
hover $((COL + 2)) "$ROW"
shot long-broken                       # 11
hover 90 20
shot long-none                         # 12
differ 11-long-broken 12-long-none
hover $((COL + 11)) "$ROW"
shot long-gone                         # 13
same 12-long-none 13-long-gone

run_in_term 'clear'
run_in_term 'la src'
hover 3 1
shot alias-with-argument               # 14
