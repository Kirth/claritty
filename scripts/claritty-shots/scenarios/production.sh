# A host that is production: the look of it, and a risky command that has to be confirmed.
#@size 140x28
#@option prompt.managed=true
#@option blocks.context_rows=true
#@option status_bar.enabled=true
#@option scopes.indent=0.75
#@option scopes.remote_motd=false
#@option production.hosts=["prod-*"]
. "$HERE/production-lib.sh"
production_scenario
