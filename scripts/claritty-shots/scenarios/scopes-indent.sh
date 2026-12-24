# Rows of shells inside of shells are further to the right, everywhere but in the grid.
#@option scopes.indent=0.75
#@option prompt.managed=true
#@option blocks.context_rows=true
#@option blocks.map="Auto"
. "$HERE/scopes-lib.sh"
scopes_indent_scenario bash
scopes_mouse_scenario bash
scopes_reload_scenario
scopes_message_scenario bash
