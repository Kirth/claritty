# A program on the alternate screen that shows the key sequences it gets:
# proves modifiers arrive (Ctrl+Shift+Up is ^[[1;6A, F5 is ^[[15~) and that
# leaving the alternate screen restores the prompt.
start_in_term "printf '\\e[?1049h\\e[HALT%s\\n' SCREEN; cat -v; printf '\\e[?1049l'"
wait_for_text ALTSCREEN
key ctrl+shift+Up F5 Return
type_text 'Symbols: ~!@#$%^&*()_+{}|:"<>?'
key Return
shot keys-in-cat
key ctrl+d
wait_for_prompt
shot back-at-prompt
