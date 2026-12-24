# The same with a prompt on the right, which shares the row of the command with the chips.
#@shell zsh rprompt
. "$HERE/zsh.sh"
KNOWN_GAP_EMPTY_PROMPT='zsh draws RPROMPT behind the end of PS1, where the shell integration puts
  133;B, so the terminal cannot tell it from input'
links_files
zsh_scenario
