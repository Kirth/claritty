# Paths in the output of `git`, run in a directory below the top of the repository.
#@option env.EDITOR="nvim"
#@option env.VISUAL=""
. "$HERE/links.sh"
links_setup
long=a-directory-with-a-long-name/another-directory-with-a-long-name/and-one-more/with-a-file.txt
seq 1 40 > "$demo/src/numbers.txt"
mkdir -p "$demo/src/src" "$demo/src/docs" "$(dirname "$demo/$long")"
# Paths relative to the wrong directory would lead to these.
cp "$demo/src/numbers.txt" "$demo/src/src/"
cp "$demo/docs/notes.txt" "$demo/src/docs/"
printf 'x\n' > "$demo/docs/gone.md"
printf 'x\n' > "$demo/$long"
printf 'x\n' > "$demo/docs/other notes.txt"
repository
sed -i 's/^30$/thirty/' "$demo/src/numbers.txt"
printf 'y\n' >> "$demo/$long"
printf 'y\n' >> "$demo/docs/other notes.txt"
rm "$demo/docs/gone.md"
in_demo git mv docs/notes.txt docs/moved.txt
printf 'new\n' > "$demo/src/new file.rs"

show 'git status' src
at 'numbers.txt'
hover $((COL + 1)) "$ROW"
shot status                            # 01
inserts '../docs/other notes.txt' "$demo/docs/other notes.txt"
inserts '../docs/moved.txt' "$demo/docs/moved.txt"
inserts 'new file.rs' "$demo/src/new file.rs"
no_link status-deleted '../docs/gone.md'          # 02, 03

show 'git status -s' src
at '../docs/moved.txt'
hover $((COL + 1)) "$ROW"
shot short-status                      # 04
inserts '"../docs/other notes.txt"' "$demo/docs/other notes.txt"
no_link short-status-deleted '../docs/gone.md'    # 05, 06

# These are relative to the top.
show 'git diff --stat' src
at 'src/numbers.txt'
hover $((COL + 1)) "$ROW"
shot stat                              # 07
inserts 'src/numbers.txt' "$demo/src/numbers.txt"
no_link stat-truncated '.../'          # 08, 09

show 'git diff numbers.txt' src
at '@@ -27'
hover $((COL + 1)) "$ROW"
shot diff                              # 10
edits '@@ -27' '+27' "$demo/src/numbers.txt"
inserts 'b/src/numbers.txt' "$demo/src/numbers.txt"

# Through filters, and behind `cd`.
show 'cd src && git status -s | grep -v docs | cat'
SHOWN_IN=$demo/src
inserts '"new file.rs"' "$demo/src/new file.rs"
shot pipeline                          # 11
