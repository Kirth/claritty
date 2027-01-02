# Helpers for the containers* scenarios, sourced by them. `kubectl exec` and `docker exec` are scripts that
# start what they are told to with another home directory and name, and with dash as `sh`.

. "$HERE/remote-lib.sh"

# The shells in there do not count their prompts like the others, so this looks at what they print.
prompts() { text_count $'\e]133;B'; }
_more_prompts() { [ "$(prompts)" -gt "$1" ]; }
press_and_wait() {
  local before; before=$(prompts)
  key Return
  wait_until "a prompt after #$before" _more_prompts "$before"
  sleep_ms 150
}
run() { type_text "$1"; press_and_wait; }

# restart: another shell, which finds the programs that the scenario made.
restart() {
  close_terminal
  start_terminal
  sleep_ms 300
  run "PS1=\${PS1/'\\w'/'\\W'}"
  run 'clear'
}

# Short, as the prompt has all of it.
CONTAINERS=/tmp/claritty-pods
rm -rf "$CONTAINERS"

# container_home NAME: where the files of a container are.
container_home() { echo "$CONTAINERS/$1"; }

# containers NAME...: pods, and containers of docker.
containers() {
  local name home
  mkdir -p "$CONTAINERS/bin"
  ln -sf "$(command -v dash)" "$CONTAINERS/bin/sh"
  { printf '#!%s\n' "$(command -v bash)"; echo 'echo "$HOSTNAME"'; } | program "$CONTAINERS/bin/uname"
  for name in "$@"; do
    home=$(container_home "$name")
    mkdir -p "$home"
    cp -a "$demo" "$home/demo"
  done
}

# exec_program FILE: `kubectl` or `docker`. It writes down how it was called.
exec_program() {
  { printf '#!%s\nIN=%q TOOLS=%q LOG=%q\n' "$(command -v bash)" "$CONTAINERS" "$STATE/bin" \
      "$HOME_DIR/exec.log"; cat <<'SCRIPT'; } | program "$1"
echo "${0##*/} ${*:0:0}$(printf '%s ' "$@" | head -n 1)" >> "$LOG"
name= terminal=
[ ! -t 0 ] || terminal=1
while [ $# -gt 0 ]; do
  case $1 in
    exec|--) shift ;;
    -n|-c|-u|--context|--namespace|--container) shift 2 ;;
    -*) shift ;;
    *) [ -z "$name" ] || break; name=$1; shift ;;
  esac
done
cd "$IN/$name" || exit 1
# Not `exec`: the program in the foreground is this one.
${terminal:+"$TOOLS/with-terminal"} env -i HOME="$IN/$name" PATH="$IN/bin:$PATH" TERM="$TERM" LC_ALL=C.UTF-8 TZ=UTC \
  HOSTNAME="$name" "$@"
SCRIPT
}

# kube_context NAME [HOME]
kube_context() {
  mkdir -p "${2:-$HOME_DIR}/.kube"
  printf 'current-context: %s\ncontexts:\n- context:\n    namespace: shop\n  name: %s\n' "$1" "$1" \
    > "${2:-$HOME_DIR}/.kube/config"
}

# connections_are N: how often there was an `exec` without a terminal.
connections_are() {
  local count
  count=$(grep -c ' exec -i ' "$HOME_DIR/exec.log" || true)
  [ "$count" = "$1" ] || fail "$count connections instead of $1: $(cat "$HOME_DIR/exec.log")"
}


desktop() {
  { printf '#!%s\n' "$(command -v bash)"; printf 'echo "$1" > %q\n' "$STATE/opened"; } | program "$STATE/bin/xdg-open"
}

# open_there TEXT COMMAND: double click a file in the output. Sets COPY.
open_there() {
  rm -f "$STATE/opened"
  find_output "$1" "$2"
  hover $((COL + 1)) "$ROW"
  sleep_ms 900
  double_click_cell $((COL + 1)) "$ROW"
  wait_until "$1 to open" test -s "$STATE/opened"
  COPY=$(cat "$STATE/opened")
  mouse_move_cell 100 20
}

# rest_on TEXT COMMAND: leave the pointer on something in the output, after it was somewhere else.
rest_on() {
  find_output "$1" "$2"
  hover 110 25
  hover $((COL + 1)) "$ROW"
  sleep_ms 2000
}
