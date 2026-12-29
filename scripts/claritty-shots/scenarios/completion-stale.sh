# Nothing of the list of paths stays on the screen when only a part of the window is damaged. Like
# overlay-stale, which has the same for everything else.
#@size 110x34
#@option completion.paths=true
#@option completion.max_rows=3
. "$HERE/completion-lib.sh"
. "$HERE/stale-lib.sh"
completion_setup
run_in_term 'ls -l'
type_text 'cat s'
pause
complete open
key Down
complete moved
key Down
key Down
complete scrolled
type_text 'c'
pause
complete narrower
key Tab
pause
complete accepted
key ctrl+u
type_text 'cat s'
pause
key Escape
complete escaped
key ctrl+u
type_text 'cat s'
pause
key Return
wait_for_prompt
complete ran
# Above the prompt at the bottom of the window.
run_in_term 'seq 60'
type_text 'cat '
type_text './'
pause
complete bottom
key BackSpace BackSpace
pause
complete bottom-closed
