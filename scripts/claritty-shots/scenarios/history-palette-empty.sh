# The history palette without anything to show, and what it says about it.
#@option general.ipc_socket=true
run() { wait_for_input; run_in_term "$1"; }
# The IPC client does not wait for the terminal to apply the change.
msg_config() { run "$bin msg config $*"; run clear; sleep_ms 500; }

wait_for_input
key ctrl+shift+r
shot nothing-recorded                  # 01
key Escape

msg_config "history.enabled=false"
key ctrl+shift+r
shot disabled                          # 02
type_text x
key alt+d Down Return Delete Tab
shot disabled-keys                     # 03
key Escape

msg_config --reset
msg_config "'history.path=\"$HOME_DIR/none/history.db\"'"
key ctrl+shift+r
shot no-database                       # 04
key Escape

echo 'This is not a database, but a text file that is in the way.' > "$HOME_DIR/broken.db"
msg_config "'history.path=\"$HOME_DIR/broken.db\"'"
key ctrl+shift+r
shot unusable                          # 05
key Escape

msg_config --reset
key ctrl+shift+r
type_text 'no-such-command'
shot no-match                          # 06
key alt+d
shot no-match-anywhere                 # 07
key Escape
close_terminal
