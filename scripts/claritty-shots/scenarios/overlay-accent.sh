# The accent color on a bright background, and a configured one.
#@size 110x34
#@option colors.primary.background="#fdf6e3"
#@option colors.primary.foreground="#30404a"
#@option colors.normal.black="#fdf6e3"
. "$HERE/links.sh"
links_setup
msg_config() {
  "$bin" msg --socket "$(ls "$XDG_RUNTIME_DIR"/Alacritty-*.sock | head -n1)" config "$@" || fail 'no answer'
  sleep_ms 300
}

run_in_term 'ls missing'
run_in_term 'ls -l'
start_in_term 'sleep 60'
sleep_ms 1500
find_output docs 'ls -l'
open_menu $((COL + 1)) $((ROW + 2))
shot bright-menu                       # 01
key Escape
key ctrl+c
wait_for_prompt
run_in_term 'clear'
run_in_term 'ls missing'
wait_for_input
sleep_ms 300
key ctrl+shift+r
shot bright-palette                    # 02
key Escape
msg_config 'overlay.accent="#d0408a"'
key ctrl+shift+r
shot configured                        # 03
differ 02-bright-palette 03-configured
key Escape
