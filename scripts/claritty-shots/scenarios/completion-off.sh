# Without the list nothing is different: Tab is the shell's.
#@option completion.paths=false
. "$HERE/completion-lib.sh"
completion_setup
run_in_term 'show() { printf "%s" "$1" > ~/argument; }'
run_in_term 'clear'
type_text 'show ./READM'
pause
shot nothing                           # 01
key Tab
pause
shot completed                         # 02
key Return
wait_for_prompt
argument_is ./README.md
type_text 'show ./s'
pause
shot no-list                           # 03
key Return
wait_for_prompt
argument_is ./s
