# The same in zsh.
#@shell zsh
#@option scopes.indent=0.75
#@option prompt.managed=true
#@option blocks.context_rows=true
#@option blocks.map="Auto"
. "$HERE/scopes-lib.sh"
scopes_indent_scenario zsh
scopes_mouse_scenario zsh
scopes_reload_scenario
scopes_message_scenario zsh
