# Command block decorations: stripes, chips and the tint of failures; nothing
# for prompts that never ran a command, and nothing on the alternate screen.
. "$HERE/blocks-lib.sh"
blocks_start

run_in_term "ls -l"
run_in_term "sleep 1.2; cat README.md"
run_in_term "ls missing"
run_in_term "(echo 'running 3 tests'; echo 'test result: FAILED'; exit 101)"
run_in_term "true"
key Return
wait_for_prompt
type_text "not run"
key ctrl+c
wait_for_prompt
shot finished                          # 01

# A search leaves everything readable, and closing it restores the frame.
key ctrl+shift+f
type_text "test"
shot search                            # 02
key Escape

start_in_term "printf '\e[?1049h\e[HALTERNATE'; read -rsn1; printf '\e[?1049l'"
wait_for_text "ALTERNATE" 2
shot alt-screen                        # 03
key q
wait_for_prompt
shot alt-screen-left                   # 04
