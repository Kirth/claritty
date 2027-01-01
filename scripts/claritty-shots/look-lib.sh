# What the look* scenarios show, sourced by them: a history and some directories.
. "$HERE/completion-lib.sh"

look_setup() {
  local name
  for name in assets benches docs examples scripts src target tests; do
    mkdir -p "$HOME_DIR/Work/$name"
  done
  printf 'x\n' > "$HOME_DIR/Work/notes.md"
  touch -d '3 days ago' "$HOME_DIR/Work/docs"
  touch -d '40 days ago' "$HOME_DIR/Work/examples"
  touch -d '9 months ago' "$HOME_DIR/Work/tests"
  ln -sfn docs "$HOME_DIR/Work/latest"
  completion_setup
  fixture=$REPO/target/release/examples/history_fixture
  (cd "$REPO" && cargo build -q --release -p claritty_store --example history_fixture) \
    || fail "cannot build the history fixture"
}

# Commands of the last days: age, host, directory, branch, exit status, ms, command, output.
look_history() {
  sleep_ms 400   # the recorder commits in batches
  printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' \
    130 claritty "$HOME_DIR/Work" main 0 18 'git status --short' \
    'M  src/search.rs\nM  src/theme.rs\nA  src/preview.rs\n?? notes.md' \
    250 claritty "$HOME_DIR/Work" main 0 26 'git diff --stat' ' src/search.rs | 2 +-' \
    490 claritty "$HOME_DIR/Work" main 1 1200 'git push' 'error: failed to push some refs' \
    730 claritty "$HOME_DIR/Work" feat/list 0 32 'git log -5 --oneline' 'd1a8849 Look at vim' \
    200000 claritty "$HOME_DIR/Work" feat/list 0 9 'git branch' '* feat/list' \
    260000 claritty "$HOME_DIR/Work/src" main 0 842 'sudo -u demo git fetch origin' 'done' \
    5000000 claritty "$HOME_DIR/Work" main 0 61000 'cargo test --workspace' 'ok' \
    8000 web-1 /srv/api main 2 1000 'kubectl apply' 'error: no such file' \
    7000 web-2 /srv/api main 0 95000 'make deploy' 'ok' \
    | "$fixture" --add "$HOME_DIR/.local/state/claritty/history.db" || fail "cannot add commands"
}
