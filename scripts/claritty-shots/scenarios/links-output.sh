# Paths as other programs print them.
. "$HERE/links.sh"
links_setup
cat > "$demo/out.txt" <<'OUT'
 M src/main.rs
?? "Meeting Notes.txt"
 D src/gone.rs
error[E0308]: mismatched types
 --> src/main.rs:2:5
Notes in 'my files/it'\''s here.txt'
Meeting\ Notes.txt docs/ build.sh*
a_very_long_word_to_reach_the_end_of_the_row_________________________________________ src/main.rs:12:34 end
OUT
printf 'file \e]8;;file://%s/docs\aLink to a file\e]8;;\a web \e]8;;https://example.com\adocs\e]8;;\a\n' \
  "$demo" >> "$demo/out.txt"
run_in_term 'clear; cat out.txt'
hover 90 20
shot none                              # 01
hover 5 0
shot git-modified                      # 02
hover 12 1
shot git-quoted-space                  # 03
hover 5 2
shot git-deleted                       # 04
same 01-none 04-git-deleted
hover 18 4
shot rustc                             # 05
hover 10 6
shot escaped-space                     # 06
hover 31 6
shot classifier                        # 07
hover 90 7
shot wrapped                           # 08
click_link 2 8
shot wrapped-menu                      # 09
key Escape
hover 12 9
shot hyperlink-file                    # 10
click_link 12 9
shot hyperlink-file-menu               # 11
key Escape
# An OSC 8 link to a web page stays with Alacritty, even if its text is a directory.
hover 26 9
shot hyperlink-web                     # 12
