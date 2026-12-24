# The same with the bar above the terminal.
#@size 110x24
#@option status_bar.position="Top"
#@option prompt.managed=true
#@option blocks.context_rows=true
#@option status_bar.enabled=true
. "$HERE/status-bar-lib.sh"
. "$HERE/context.sh"
context_status_scenario
