# The list of paths at a zsh prompt with a right prompt. The shell reports the line there.
#@shell zsh rprompt
#@option completion.paths=true
. "$HERE/completion-lib.sh"
mkdir -p "$demo/scripts"
printf 'x\n' > "$demo/setup.py"
links_files
# What the shell says about the line. The marks are in between what it draws.
reported() { wait_for_text $'k=line;line='"$1"$'\a'; }
run_in_term "cd $demo; show() { printf '%s' \"\$1\" > ~/argument }"
run_in_term 'clear'
wait_for_input
type_text 'show ./s'
pause
shot open                              # 01
key Down
key Down
key Tab
reported 'show%20./src/'
pause
shot next                              # 02
nothing_ran
type_text 'mai'
pause
key Tab
reported 'show%20./src/main.rs%20'
key Return
wait_for_prompt
argument_is ./src/main.rs
wait_for_input
type_text "show 'docs"
pause
shot quoted                            # 03
key Tab
pause
type_text "'"
key Return
wait_for_prompt
argument_is docs/
# In the middle of a word there is no list.
wait_for_input
type_text 'show ./src'
pause
key Left Left
pause
shot in-word                           # 04
type_text 'x'
pause
shot in-word-typed                     # 05
