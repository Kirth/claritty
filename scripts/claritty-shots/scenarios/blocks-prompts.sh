# Prompts with several rows, and text on the right.
. "$HERE/blocks-lib.sh"
blocks_start

run_in_term "PS1=\$'\\n\\[\\e[36m\\]~/demo on main\\[\\e[0m\\]\\n> '; clear"
run_in_term "ls"
run_in_term "ls missing"
shot two-rows                          # 01
# A prompt at the right edge, like zsh's RPROMPT.
run_in_term "PS1='\\[\\e7\\e[88G12:34:56\\e8\\]\$ '; clear"
run_in_term "ls"
run_in_term "ls missing"
run_in_term "echo a command that comes close to the prompt on the right edge of it"
shot right-prompt                      # 02
