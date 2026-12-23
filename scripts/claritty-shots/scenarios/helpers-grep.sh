# Places in the output of `rg`, `grep` and `git grep`.
#@option env.EDITOR="nvim"
#@option env.VISUAL=""
. "$HERE/links.sh"
links_setup
for file in docs/a.txt src/a.txt; do
  { seq 1 11; echo 'a needle: 3:4: x'; seq 13 19; echo 'the last needle'; } > "$demo/$file"
done
printf 'a needle\0\n' > "$demo/docs/needle.bin"
repository

# The numbers are links into the file named above them.
show 'rg --sort path needle'
# At the prompt line numbers and headings are only there on a terminal.
SHOWN="$SHOWN --heading -n"
at 'src/a.txt'
heading=$ROW
hover 1 $((heading + 1))
shot heading                           # 01
double_click_link 1 $((heading + 1))
pasted "nvim +12 '$demo/src/a.txt'"
nothing_ran
key ctrl+c
wait_for_prompt
at 'docs/a.txt'
double_click_link 1 $((ROW + 2))
pasted "nvim +20 '$demo/docs/a.txt'"
key ctrl+c
wait_for_prompt
inserts 'src/a.txt' "$demo/src/a.txt"

show 'grep -rn needle docs src'
at 'docs/a.txt:20'
hover $((COL + 1)) "$ROW"
shot flat                              # 02
edits 'docs/a.txt:12' '+12' "$demo/docs/a.txt"
edits 'src/a.txt:20' '+20' "$demo/src/a.txt"
no_link binary 'docs/needle.bin'       # 03, 04

show 'git grep -n --full-name needle' src
edits 'src/a.txt:12' '+12' "$demo/src/a.txt"

show 'rg -n --sort path needle | tail -2' src
edits 'a.txt:12' '+12' "$demo/src/a.txt"
shot pipeline                          # 05
