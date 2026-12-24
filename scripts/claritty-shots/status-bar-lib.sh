# Helpers for the status-bar scenarios, sourced by them. They need `status_bar.enabled=true`.
. "$HERE/links.sh"
. "$HERE/blocks-lib.sh"

# Start on an empty screen with shell integration and a short prompt. What Claritty would send as a
# notification goes to $STATE/notifications, a line for each argument.
bar_setup() {
  printf '#!%s\nprintf "%%s\\n" "$@" >> "%s/notifications"\n' "$(command -v bash)" "$STATE" > "$STATE/bin/notify-send"
  chmod +x "$STATE/bin/notify-send"
  run_in_term "PS1='> '"
  blocks_start
  wait_for_input
}

# A repository in ~/$1 with a commit that its upstream does not have.
bar_repository() {
  mkdir -p "$HOME_DIR/$1" && cd "$HOME_DIR/$1" || fail 'no repository'
  bar_git init -q -b "${2:-main}"
  printf 'a\n' > a; printf 'b\n' > b; printf 'c\n' > c
  bar_git add -A; bar_git commit -q -m 'First commit'
  bar_git clone -q --bare . "$HOME_DIR/upstream.git"
  bar_git remote add origin "$HOME_DIR/upstream.git"
  bar_git fetch -q
  bar_git branch -q --set-upstream-to "origin/${2:-main}"
  bar_git commit -q --allow-empty -m 'Second commit'
  cd "$OLDPWD" || exit 1
}
bar_git() {
  env GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null \
    GIT_AUTHOR_NAME=demo GIT_AUTHOR_EMAIL=demo@example.org \
    GIT_COMMITTER_NAME=demo GIT_COMMITTER_EMAIL=demo@example.org git "$@" || fail "git $*"
}

# bar_move X: pointer to the bar, X pixels from the left, or from the right if negative.
bar_move() {
  local x=$1 y=$(( WIN_H - CELL_H / 2 ))
  [ "$x" -ge 0 ] || x=$(( WIN_W + x ))
  [ "$BAR_TOP" = 0 ] || y=$(( CELL_H / 2 ))
  log "bar_move $1"
  be_mouse_move $(( WIN_X + x )) $(( WIN_Y + y ))
}
bar_click() { bar_move "$1"; sleep_ms 450; be_button_down "${2:-1}"; be_button_up "${2:-1}"; }

# Change the configuration of the running terminal.
configure() {
  log "configure $*"
  XDG_RUNTIME_DIR=$RUNTIME_DIR "$bin" msg --socket "$(ls "$RUNTIME_DIR"/Alacritty-*.sock | head -n1)" \
    config -w -1 "$@" || fail "cannot configure $*"
}

# lines_are N: size of the terminal according to the shell.
lines_are() {
  run_in_term 'stty size > "$HOME/size"'
  local size; size=$(cut -d' ' -f1 "$HOME_DIR/size")
  [ "$size" = "$1" ] || fail "the terminal has $size lines, not $1"
}

# Whether a line of a notification contains this.
notified() { [ -f "$STATE/notifications" ] && grep -aqF -- "$1" "$STATE/notifications"; }
