# The list of paths at a bash prompt: when it opens, which keys it takes, and what is on the line then.
#@option completion.paths=true
. "$HERE/completion-lib.sh"
completion_setup
run_in_term 'show() { printf "%s" "$1" > ~/argument; }'
run_in_term 'clear'

shot empty                             # 01
type_text 'cd '
pause
shot cd                                # 02
differ 01-empty 02-cd
key ctrl+u
pause
type_text 'cd'
pause
key ctrl+u
pause
shot closed                            # 03
same 01-empty 03-closed

type_text 'vim ./s'
pause
shot vim                               # 04
type_text 'r'
pause
shot narrower                          # 05
differ 04-vim 05-narrower
# A directory, and on in there.
key Tab
pasted 'vim ./src/'
pause
shot in-src                            # 06
type_text 'm'
pause
key Tab
pasted 'vim ./src/main.rs'
pause
shot file                              # 07
nothing_ran
key ctrl+u

# Down chooses, Enter takes what was chosen and runs nothing.
type_text 'show ./s'
pause
# The directory used before comes first now, then the others by name.
key Down Down
pause
shot chosen                            # 08
key Return
pasted 'show ./setup.py'
pause
nothing_ran
key Return
wait_for_prompt
argument_is ./setup.py

# Enter with nothing chosen runs the line as it is.
type_text 'show ./s'
pause
key Return
wait_for_prompt
argument_is ./s

# What was typed is in the middle of the name, which needs quotes.
type_text 'show ./FILES'
key BackSpace BackSpace BackSpace BackSpace BackSpace
type_text 'files'
pause
shot middle                            # 09
# Readline only draws what changed, so look at what the command gets.
key Tab
pause
type_text 'd'
pause
key Tab
pause
key Return
wait_for_prompt
argument_is './my files/deep/'

# Escape gives Tab back to the shell, which completes the only name.
run_in_term 'clear'
type_text 'show ./README'
pause
shot before-escape                     # 10
key Escape
pause
shot escaped                           # 11
differ 10-before-escape 11-escaped
type_text '.'
pause
shot still-escaped                     # 12
key Tab
pause
key Return
wait_for_prompt
argument_is ./README.md

# Up belongs to the history of the shell.
type_text 'show ./s'
pause
key Up
pause
shot history                           # 13
key ctrl+u

# Hidden files only if asked for.
type_text 'cat .h'
pause
shot hidden                            # 14
key ctrl+u

# Not while a command runs, and not in programs.
run_in_term 'clear'
start_in_term 'cat'
sleep_ms 300
type_text 'cat ./s'
pause
shot running                           # 15
key ctrl+c
wait_for_prompt
start_in_term 'less README.md'
pause
type_text '/cat ./s'
pause
shot program                           # 16
key ctrl+c
key q
wait_for_prompt
if command -v vim > /dev/null; then
  start_in_term 'vim -u NONE README.md'
  sleep_ms 1500
  type_text 'icat ./s'
  pause
  shot vim-program                     # 17
fi
