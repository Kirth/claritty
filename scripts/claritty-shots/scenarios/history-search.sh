# The search language of the history palette, and the same searches with `alacritty history`.
#@size 120x36
#@option debug.log_level="Debug"
run() { wait_for_input; run_in_term "$1"; }

fixture=$REPO/target/release/examples/history_fixture
(cd "$REPO" && cargo build -q --release -p claritty_store --example history_fixture) \
  || fail "cannot build the history fixture"

mkdir -p "$demo/foo1" "$demo/foobar/src" "$HOME_DIR/other" "$demo/.git/refs/heads"
echo 'ref: refs/heads/main' > "$demo/.git/HEAD"
echo 407c3980aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa > "$demo/.git/refs/heads/main"

run 'cd foo1'
run 'echo cargo test one'
run '(echo test cargo; exit 101)'
run 'cd ../foobar/src'
run 'echo git push'
run "seq -f 'row %g' 1 60; echo \"error: job 4711 pani\"\"cked\"; seq -f 'more %g' 1 60; false"
run 'sleep 1.2'
run 'cd ~/other'
run 'echo git pull origin'
run 'cd ~/demo'
wait_for_input
sleep_ms 300   # the recorder commits in batches

# Commands of other machines and days: age, host, directory, branch, exit status, ms, command, output.
db=$HOME_DIR/.local/state/claritty/history.db
printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' \
  9000 controller-01 /srv/foo7 main 0 45000 'make deploy' 'deployed\nall good' \
  8000 controller-02 /srv/foo7/data feat/search 2 1000 'kubectl apply' 'error: no such file' \
  7000 worker-1 /srv/xfoo feat/links 0 95000 'cargo test --release' 'ok' \
  400000 worker-1 /srv/xfoo main 1 10 'cat v1.txt "a:b"' 'v1' \
  | "$fixture" --add "$db" || fail "cannot add commands"

# Ids of the rows in the palette, from its log.
palette_ids() {
  grep -a 'History palette: .* results, note' "$STATE/alacritty.log" | tail -n1 \
    | sed 's/.*\[\(.*\)\].*/\1/; s/,//g'
}
_palette_shows() { [ "$(palette_ids)" = "$1" ]; }

# check QUERY COMMAND...: the CLI finds these commands, newest first, and so does the palette with
# the query typed into it.
check() {
  local query=$1 args=() rows expected; shift
  # What the palette adds by itself.
  case $query in *dir:*) ;; *) args=(--here) ;; esac
  rows=$(cd "$demo" && claritty_history --json --limit 30 "${args[@]}" -- "$query") \
    || fail "the CLI fails for $query"
  expected=$(printf '%s\n' "$@")
  [ $# -gt 0 ] || expected=
  [ "$(jq -r .command <<< "$rows")" = "$expected" ] \
    || fail "$query finds: $(jq -c .command <<< "$rows")"
  key ctrl+a BackSpace
  type_text "$query"
  wait_until "the rows of $query" _palette_shows "$(jq -r .id <<< "$rows" | xargs)"
}

one='echo cargo test one'
two='(echo test cargo; exit 101)'
push='echo git push'
long="seq -f 'row %g' 1 60; echo \"error: job 4711 pani\"\"cked\"; seq -f 'more %g' 1 60; false"
pull='echo git pull origin'
deploy='make deploy'
apply='kubectl apply'
release='cargo test --release'
cat='cat v1.txt "a:b"'

key ctrl+shift+r
shot open                              # 01

# Words.
check 'cargo test' "$two" "$one"
shot words                             # 02
check '"cargo test"' "$one"
shot phrase                            # 03
check 'cargo -one' "$two"
check 'cargo !one' "$two"
shot negated                           # 04
check 'dir:* ^cargo' "$release"
check 'dir:* git push$' "$push"
shot anchors                           # 05
check 'git*sh' "$push"
check 'dir:* v?.txt' "$cat"
shot glob                              # 06
check 'dir:* "a:b"' "$cat"
check 'dir:* Cargo'

# How it ended.
check 'exit:fail' "$long" "$two"
shot exit-fail                         # 07
check 'exit:101' "$two"
check 'dir:* exit:1,2' "$long" "$apply" "$cat"
shot exit-either                       # 08
check 'dir:* exit:>1' "$two" "$apply"

# Where.
check 'dir:foo*/ -cd' 'sleep 1.2' "$long" "$push" "$two" "$one" "$apply" "$deploy"
shot dir-below                         # 09
check 'dir:foo* -cd' "$two" "$one" "$deploy"
shot dir-exact                         # 10
check 'dir:foobar/src echo -error' "$push"
check 'dir:/srv/*/data' "$apply"
check 'dir:~/other echo' "$pull"
check 'dir:./foo1 echo' "$two" "$one"
check 'dir:* host:controller-*' "$apply" "$deploy"
shot host-glob                         # 11
check 'dir:* host:controller-02,worker-1' "$release" "$apply" "$cat"
check 'dir:* host:controller-02 host:worker-1' "$release" "$apply" "$cat"
shot either                            # 12
check 'dir:* -host:. -host:worker-*' "$apply" "$deploy"
shot negated-host                      # 13
check 'dir:* branch:feat/*' "$release" "$apply"
check 'branch:. sleep' 'sleep 1.2'

# When and how long.
check 'dir:* -host:. since:2d' "$release" "$apply" "$deploy"
check 'dir:* before:2d' "$cat"
check 'dir:* took:>30s' "$release" "$deploy"
shot took                              # 14
check 'took:>1s' 'sleep 1.2'

# What it printed. The preview shows the match.
check 'out:panicked' "$long"
shot output                            # 15
check 'dir:* out:"no such file"' "$apply"
check 'dir:* out:err*4711' "$long"
shot output-glob                       # 16
key Tab
shot output-full                       # 17
key Tab

# A value that means nothing is reported, and the results stay.
check 'cargo' "$two" "$one"
type_text ' exit:nope'
sleep_ms 300
[ "$(palette_ids | wc -w)" = 2 ] || fail "an invalid value changed the results"
shot invalid                           # 18
(cd "$demo" && claritty_history --here cargo exit:nope 2>&1 >/dev/null) | grep -q 'exit:nope is ignored' \
  || fail "the CLI does not report the value"

# Chips write into the text.
key ctrl+a BackSpace
type_text 'echo'
sleep_ms 300
key alt+e
shot chip-failed                       # 19
type_text ' x'
key BackSpace BackSpace
key alt+e
shot chip-ok                           # 20
key alt+e
shot chip-none                         # 21
key alt+d
shot chip-everywhere                   # 22
key ctrl+a BackSpace
type_text 'dir:foo1'
shot chip-custom                       # 23
key ctrl+a BackSpace
click_cell 19 5
sleep_ms 200
# From `any` up to `failed`.
key Up Return
failed=$(cd "$demo" && claritty_history --json --here exit:fail | jq -r .id | xargs)
wait_until "the failed commands after a click" _palette_shows "$failed"
shot chip-clicked                      # 24
key ctrl+a BackSpace

# The syntax.
key F1
shot help                              # 25
key Escape
shot help-closed                       # 26
type_text '?'
shot help-question-mark                # 27
type_text 'cargo'
shot help-typed                        # 28
key ctrl+a BackSpace
type_text '-dir:foo1 "a b" ^x took:5 git*push'
shot tokens                            # 29
resize 60 18
shot small                             # 30
key ctrl+a BackSpace F1
shot small-help                        # 31
key Escape Escape

# The CLI alone.
explained=$(cd "$demo" && claritty_history --explain --failed 'host:a*,b' '!x' exit:0 2> "$STATE/explain.err")
log "$explained"
[ "$explained" = $'not: command matches x\nhost matches a* or matches b\nexit status = 0' ] \
  || fail "--explain prints: $explained"
grep -q -- '--failed is ignored' "$STATE/explain.err" || fail "no note about --failed"
close_terminal
