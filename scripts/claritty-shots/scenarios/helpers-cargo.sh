# Places in the output of `cargo`, which start at the top of the workspace and not where it ran.
#@option env.EDITOR="nvim"
#@option env.VISUAL=""
. "$HERE/links.sh"
links_setup
mkdir -p "$demo/member/src" "$demo/member/member/src"
printf '[workspace]\nmembers = ["member"]\n' >> "$demo/Cargo.toml"
printf '[package]\nname = "member"\n' > "$demo/member/Cargo.toml"
printf 'fn member() {\n    one();\n    two();\n}\n' > "$demo/member/src/lib.rs"
# Paths relative to the wrong directory would lead to these.
cp "$demo/member/src/lib.rs" "$demo/member/member/src/"
cp "$demo/src/main.rs" "$demo/member/src/"
cat > "$HOME_DIR/cargo.txt" <<EOF
   Compiling member v0.1.0 ($demo/member)
error[E0425]: cannot find function \`two\` in this scope
 --> member/src/lib.rs:3:5
  |
3 |     two();
  |     ^^^ not found in this scope
  |
 ::: src/main.rs:1:4
  |
1 | fn main() {
  |    ---- similar

error: couldn't read
 --> src/gone.rs:1:1

error: could not compile \`src\` (lib) due to 2 previous errors

thread 'tests::it' (12) panicked at member/src/lib.rs:2:5:
no
see src/lib.rs
EOF
# The real one would take long and print something else with every version.
run_in_term 'cargo() { cat "$HOME/cargo.txt"; }; nix() { cargo; }'
show_cargo() {
  show "$1" member
  SHOWN="cat '$HOME_DIR/cargo.txt'"
}

show_cargo 'cargo build'
at 'member/src/lib.rs:3'
hover $((COL + 1)) "$ROW"
shot diagnostic                        # 01
edits 'member/src/lib.rs:3' "'+call cursor(3,5)'" "$demo/member/src/lib.rs"
edits 'src/main.rs:1' "'+call cursor(1,4)'" "$demo/src/main.rs"
no_link gone 'src/gone.rs'             # 02, 03
no_link not-compiled 'src`'            # 04, 05

show_cargo 'nix develop -c cargo test 2>&1 | cat'
at 'member/src/lib.rs:2'
hover $((COL + 1)) "$ROW"
shot panic                             # 06
edits 'member/src/lib.rs:2' "'+call cursor(2,5)'" "$demo/member/src/lib.rs"
# What a test prints is read by the default helper.
at 'see src/lib.rs'
insert_link $((COL + 5)) "$ROW"
pasted "'$demo/member/src/lib.rs'"
