# Helpers for the production* scenarios, sourced by them. `ssh` and `kubectl` are scripts, nothing leaves
# the machine, and what gets deleted is in the private home directory of the run.

run() { wait_for_input; run_in_term "$1"; }

program() { cat > "$STATE/bin/$1"; chmod +x "$STATE/bin/$1"; }

# The host is a shell with another home directory. Those called *plain* do not take the integration.
production_programs() {
  mkdir -p "$HOME_DIR/remote" "$HOME_DIR/.kube"
  local rc
  for rc in bashrc zshrc; do
    { printf 'export CLARITTY_SHOTS_STATE=%q\n' "$STATE"; cat "$HERE/shell/$rc"; } > "$HOME_DIR/remote/.$rc"
  done
  cp -r "$demo" "$HOME_DIR/remote/demo"
  printf '. ~/.bashrc\n' > "$HOME_DIR/remote/.bash_profile"
  { printf '#!%s\n' "$(command -v bash)"; cat <<'SCRIPT'; } | program ssh
if [ "$1" = -G ]; then
  printf '%s\n' 'user deploy' "hostname ${*: -1}.example.org" 'port 22' 'serveraliveinterval 60' \
    'permitlocalcommand no'
  exit
fi
while [ $# -gt 0 ]; do
  case $1 in
    -o) case $2 in LocalCommand=*) eval "${2#LocalCommand=}" ;; esac; shift 2 ;;
    -*) shift ;;
    *) break ;;
  esac
done
host=$1; shift
cd "$HOME/remote"
[ $# = 0 ] || set -- -c "$1"
case $host in *plain*) set -- -c 'PS1="$ " ENV= exec sh' ;; esac
exec env -i HOME="$HOME/remote" USER=deploy SHELL="$SHELL" PATH="$PATH" TERM="$TERM" LC_ALL=C.UTF-8 \
  HOSTNAME="$host" "$SHELL" "$@"
SCRIPT
}

# held PATH: Enter was pressed on a command that would delete this, and did not run it.
held() { sleep_ms 600; [ -e "$1" ] || fail "$1 is gone without a confirmation"; }

# The shell must have found those, rather than the real ones.
only_scripts() {
  run "hash -r; (unset -f $1; command -v $1) > \"\$HOME/which\""
  [ "$(cat "$HOME_DIR/which")" = "$STATE/bin/$1" ] || fail "$1 is $(cat "$HOME_DIR/which")"
}

production_scenario() {
  local logs=$HOME_DIR/remote/old-logs
  production_programs
  only_scripts ssh
  mkdir -p "$logs"
  run 'clear'
  run 'ls'
  shot local                             # 01
  run 'ssh prod-web-1'
  run 'ls'
  wait_for_input
  sleep_ms 300
  shot entered                           # 02

  type_text 'rm -rf old-logs'
  key Return
  held "$logs"
  shot held                              # 03
  type_text '/x'
  sleep_ms 300
  shot edited                            # 04
  key BackSpace BackSpace Return
  held "$logs"
  PROMPTS_SEEN=$(prompt_count)
  key Return
  wait_for_prompt
  [ ! -e "$logs" ] || fail 'the command did not run once it was confirmed'
  wait_for_input
  sleep_ms 300
  shot confirmed                         # 05

  run 'exit'
  wait_for_input
  sleep_ms 300
  shot left                              # 06

  # Nobody there asks, so the terminal does.
  mkdir -p "$logs"
  start_in_term 'ssh prod-plain-1'
  sleep_ms 1000
  type_text 'rm -rf old-logs'
  key Return
  held "$logs"
  shot held-without-integration          # 07
  key Return
  sleep_ms 500
  [ ! -e "$logs" ] || fail 'the second Enter did not get to the shell'
  type_text 'exit'
  key Return
  wait_for_input
  sleep_ms 500

  key ctrl+shift+r
  sleep_ms 300
  key alt+d
  type_text 'is:prod'
  sleep_ms 500
  shot palette                           # 08
  key Escape
  history_expect 'map(select(.command == "rm -rf old-logs")) | length == 1
    and (.[0].flags | index("prod") and index("confirmed"))'
  history_expect 'map(select(.command == "ls"))[0].flags == []'
}
