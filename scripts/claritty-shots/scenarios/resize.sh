# Window resize: the grid follows the window and the shell reflows.
run_in_term "seq -f 'line %03g' 1 40"
run_in_term "printf '%s\\n' \"\$(printf 'abcdefghij%.0s' 1 2 3 4 5 6 7 8 9)\""
shot before
resize 60 15
run_in_term 'echo "cols=$(tput cols) lines=$(tput lines)"'
shot small-60x15
resize 120 36
run_in_term 'echo "cols=$(tput cols) lines=$(tput lines)"'
shot large-120x36
