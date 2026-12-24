# The same in zsh, whose own prompt has a part on the right.
#@shell zsh rprompt
#@size 80x20
#@option prompt.managed=true
. "$HERE/context.sh"
run 'clear'
run 'ls docs'
run 'ls missing'
wait_for_input
shot managed                             # 01, red after a failure
run 'true'
wait_for_input
type_text "echo 'more"
key Return
sleep_ms 300
shot continuation                        # 02
key ctrl+c
wait_for_prompt
run 'export CLARITTY_PROMPT=0'
run 'ls docs'
wait_for_input
shot own                                 # 03
run 'export CLARITTY_PROMPT=managed'
run 'clear'
wait_for_input
shot managed-again                       # 04
