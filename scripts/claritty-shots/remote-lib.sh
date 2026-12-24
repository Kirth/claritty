# Helpers for the links-remote* scenarios, sourced by them. `ssh` is a script that starts a shell with
# another home directory and name, so nothing leaves the machine. Like the real one it has a terminal of
# its own for that shell, and it also runs commands.

. "$HERE/links.sh"

run() { wait_for_input; run_in_term "$1"; }

program() { cat > "$1"; chmod +x "$1"; }

# remote_home HOST: where the files of a host are.
remote_home() { echo "$HOME_DIR/hosts/$1"; }

# remote_hosts HOST...
remote_hosts() {
  local host home
  mkdir -p "$HOME_DIR/hosts/bin"
  for host in "$@"; do
    home=$(remote_home "$host")
    mkdir -p "$home"
    cp -a "$demo" "$home/demo"
    { printf 'export CLARITTY_SHOTS_STATE=%q\n' "$STATE"; cat "$HERE/shell/bashrc"
      printf "PS1=\${PS1/'\\\\w'/'\\\\W'}\n"; } > "$home/.bashrc"
    printf '. ~/.bashrc\n' > "$home/.bash_profile"
  done
  { printf '#!%s\n' "$(command -v python3)"; cat <<'SCRIPT'; } | program "$STATE/bin/with-terminal"
import fcntl, os, pty, sys, termios
size = fcntl.ioctl(0, termios.TIOCGWINSZ, bytes(8))
def read(fd):
    return os.read(fd, 65536)
pid, fd = pty.fork()
if pid == 0:
    fcntl.ioctl(0, termios.TIOCSWINSZ, size)
    os.execvp(sys.argv[1], sys.argv[1:])
import tty
old = termios.tcgetattr(0)
tty.setraw(0)
try:
    pty._copy(fd, read, read)
except OSError:
    pass
finally:
    termios.tcsetattr(0, termios.TCSAFLUSH, old)
sys.exit(os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1]) & 255)
SCRIPT
  # On the other side: the name of the host, and an editor that only says what it was asked for.
  { printf '#!%s\n' "$(command -v bash)"; echo 'echo "$HOSTNAME"'; } | program "$HOME_DIR/hosts/bin/uname"
  { printf '#!%s\n' "$(command -v bash)"; echo 'printf "%s|" "$HOSTNAME" "$@" >> "$HOSTS/edited"'; } \
    | program "$HOME_DIR/hosts/bin/there-edit"
  { printf '#!%s\nHOSTS=%q TOOLS=%q\n' "$(command -v bash)" "$HOME_DIR/hosts" "$STATE/bin"; cat <<'SCRIPT'; } \
    | program "$STATE/bin/ssh"
if [ "$1" = -G ]; then
  printf '%s\n' 'user me' "hostname ${*: -1}" 'port 22' 'serveraliveinterval 60' 'permitlocalcommand no'
  exit
fi
terminal=1
while [ $# -gt 0 ]; do
  case $1 in
    --) shift; break ;;
    -T) terminal=; shift ;;
    -o) case $2 in LocalCommand=*) eval "${2#LocalCommand=}" ;; esac; shift 2 ;;
    -l|-p) shift 2 ;;
    -*) shift ;;
    *) break ;;
  esac
done
host=$1; shift
echo "$terminal $host" >> "$HOSTS/connections"
[ -d "$HOSTS/$host" ] && [ ! -e "$HOSTS/down" -o -n "$terminal" ] \
  || { echo "me@$host: Permission denied (publickey)." >&2; exit 255; }
cd "$HOSTS/$host"
[ $# = 0 ] || set -- -c "$*"
# Not `exec`: the program in the foreground is ssh.
${terminal:+"$TOOLS/with-terminal"} env -i HOME="$HOSTS/$host" USER=me SHELL="$BASH" HOSTS="$HOSTS" \
  PATH="$HOSTS/bin:$PATH" TERM="$TERM" LC_ALL=C.UTF-8 TZ=UTC HOSTNAME="$host" EDITOR=there-edit "$BASH" "$@"
SCRIPT
}

# enter HOST: connect, and start on an empty screen in ~/demo there.
enter() {
  run "ssh $1"
  run 'cd demo'
  run 'clear'
}

# has FILE TEXT: wait until a file has exactly this in it.
has() { wait_until "'$2' in $1" _has "$1" "$2"; }
_has() { [ "$(cat "$1" 2>/dev/null)" = "$2" ]; }
