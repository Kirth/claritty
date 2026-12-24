# What clicks in the bar do.
#@size 100x12
#@option status_bar.enabled=true
. "$HERE/status-bar-lib.sh"
mkdir -p "$HOME_DIR/Computer/it's here/alacritty"
bar_setup

run_in_term "cd ~/Computer/it\\'s\\ here/alacritty"
wait_for_input
bar_move 135
sleep_ms 400
shot hover                             # 01

# A parent directory, right away.
PROMPTS_SEEN=$(prompt_count)
bar_click 135
ran "cd '$HOME_DIR/Computer/it'\\''s here'"
cwd_is "$HOME_DIR/Computer/it's here"
wait_for_input
PROMPTS_SEEN=$(prompt_count)
bar_click 15
ran "cd '$HOME_DIR'"
cwd_is "$HOME_DIR"

# Only at an empty prompt.
run_in_term 'cd ~/demo/src'
run_in_term clear
wait_for_input
type_text 'echo '
PROMPTS_SEEN=$(prompt_count)
bar_click 48
pasted "echo cd '$HOME_DIR/demo'"
sleep_ms 300
nothing_ran
shot pasted                            # 02
key ctrl+c
wait_for_prompt
cwd_is "$HOME_DIR/demo/src"

# And not while something runs.
start_in_term 'sleep 2'
sleep_ms 700
bar_click 48
wait_for_prompt
cwd_is "$HOME_DIR/demo/src"

# Menu of a directory.
wait_for_input
bar_click 48 3
sleep_ms 400
shot menu                              # 03
PROMPTS_SEEN=$(prompt_count)
key i
pasted "'$HOME_DIR/demo'" 2
nothing_ran
key ctrl+c
wait_for_prompt

# The state leads to the command.
run_in_term clear
run_in_term 'seq 50; (exit 7)'
sleep_ms 400
shot before-scroll                     # 04
bar_click -160
sleep_ms 400
shot scrolled                          # 05
differ 04-before-scroll 05-scrolled

# The history.
bar_click -50
sleep_ms 500
shot history                           # 06
differ 05-scrolled 06-history
key Escape
