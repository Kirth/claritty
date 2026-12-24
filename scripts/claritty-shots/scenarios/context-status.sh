# Context rows, managed prompt and status bar together.
#@size 110x24
#@option prompt.managed=true
#@option blocks.context_rows=true
#@option status_bar.enabled=true
. "$HERE/status-bar-lib.sh"
. "$HERE/context.sh"
context_status_scenario
