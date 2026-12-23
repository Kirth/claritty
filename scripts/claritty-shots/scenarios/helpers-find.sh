# Paths in the output of `find`, `fd` and `tree`.
. "$HERE/links.sh"
links_setup
mkdir -p "$demo/src/docs/inner" "$demo/docs/inner"
printf 'x\n' | tee "$demo/src/docs/inner/a b.txt" > "$demo/docs/inner/a b.txt"
printf 'x\n' > "$demo/docs/gone.txt"
repository

show 'find docs src -name "*.txt" | sort'
at 'docs/inner/a b.txt'
hover $((COL + 1)) "$ROW"
shot find                              # 01
inserts 'src/docs/inner/a b.txt' "$demo/src/docs/inner/a b.txt" 20
at 'docs/gone.txt'
rm "$demo/docs/gone.txt"
SHOWN="cd '$demo' && { find docs src -name '*.txt'; echo docs/gone.txt; } | sort"
no_link gone 'docs/gone.txt'           # 02, 03

show 'fd --threads 1 -e txt . docs' src
inserts 'docs/inner/a b.txt' "$demo/src/docs/inner/a b.txt" 14
shot fd                                # 04

show 'fd -l inner src'
inserts 'src/docs/inner' "$demo/src/docs/inner"

show 'tree --noreport src'
at 'a b.txt'
hover $((COL + 1)) "$ROW"
shot tree                              # 05
inserts 'a b.txt' "$demo/src/docs/inner/a b.txt" 1
# A directory: this runs right away.
at 'inner'
double_click_link $((COL + 1)) "$ROW"
ran "cd '$demo/src/docs/inner'"
cwd_is "$demo/src/docs/inner"
