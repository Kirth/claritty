# Indented rows and their lines on a HiDPI screen, without any window padding.
#@size 70x20
#@scale 2
#@option scopes.indent=0.75
#@option prompt.managed=true
#@option blocks.context_rows=true
#@option window.padding.x=0
. "$HERE/scopes-lib.sh"
PAD_X=0
update_geometry
cp "$HERE/shell/bashrc" "$HOME_DIR/.bashrc"
run 'clear'
run 'ls'
run 'bash'
run 'ls missing'
run 'bash'
run 'ls docs'
wait_for_input
type_text 'echo typed'
shot levels                            # 01
