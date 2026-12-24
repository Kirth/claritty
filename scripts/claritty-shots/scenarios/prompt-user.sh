# Context rows above the user's own prompt, `managed = false`, with another accent and symbol to
# see that these are not used.
#@size 80x20
#@option blocks.context_rows=true
#@option prompt.symbol="X"
. "$HERE/context.sh"
context_files
run 'cd ~/demo'
run 'clear'
run 'ls docs'
run 'cd ~/other'
run 'ls missing'
wait_for_input
shot rows
