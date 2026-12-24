# The zsh* scenarios: everything that depends on the shell, once through. Claritty loads its
# integration into this zsh by itself, like for a user.

. "$HERE/links.sh"

# Scenarios set this to the reason why commands are only pasted at an empty prompt. Then the checks
# that they run are skipped. Remove it from the scenario when that is fixed.
KNOWN_GAP_EMPTY_PROMPT=

# expect_run COMMAND: the overlay just ran this at the empty prompt.
expect_run() {
  if [ -z "$KNOWN_GAP_EMPTY_PROMPT" ]; then
    ran "$1"
    return
  fi
  log "KNOWN GAP, skipped: \`$1\` runs at an empty prompt: $KNOWN_GAP_EMPTY_PROMPT"
  sleep_ms 500
  nothing_ran
  # Go on as if it did.
  key Return
  wait_for_prompt
}

run() { wait_for_input; run_in_term "$1"; }
# The line of the cursor is the last one with a prompt; the screen starts empty.
fresh() { run 'cd ~/demo'; run 'clear'; wait_for_input; }

zsh_scenario() {
  # Decorations, on an exit status, a duration, an empty line and an interrupted one.
  fresh
  shot empty                             # 01
  run 'echo hello'
  run 'ls missing'
  run 'sleep 1.2'
  key Return
  wait_for_prompt
  wait_for_input
  type_text 'not run'
  key ctrl+c
  wait_for_prompt
  shot blocks                            # 02
  mouse_move_cell 45 0
  shot buttons                           # 03
  differ 02-blocks 03-buttons
  mouse_move_cell 95 28

  # History.
  run ' echo secret-with-space'
  run 'cd docs'
  run "printf 'one\\ntwo\\n'"
  sleep_ms 300
  history_expect 'map(.command) | index("echo hello") and index("ls missing") and index("cd docs")'
  history_expect 'map(select(.command == "ls missing"))[0] | .exit_code != 0 and .cwd == $demo' \
    --arg demo "$demo"
  history_expect 'map(select(.command | startswith("printf")))[0] | .exit_code == 0 and
    .total_lines == 2 and .cwd == $docs' --arg docs "$demo/docs"
  history_expect 'map(select(.command | startswith("sleep")))[0].duration_ms >= 1200'
  history_expect 'map(select(.command | contains("secret-with-space") or contains("not run"))) == []'

  # `ll` is an alias, and its output is read like that of `ls -l`: `docs` is only a link where it
  # is a name, and a name with a blank is one link.
  fresh
  run 'll'
  find_output "'my files'" 'ls -l'
  hover $((COL + 5)) "$ROW"
  shot alias                             # 04
  open_menu $((COL + 5)) "$ROW"
  shot alias-menu                        # 05
  key Escape

  # Double click on a directory.
  find_output docs 'ls -l'
  wait_for_input
  PROMPTS_SEEN=$(prompt_count)
  double_click_link $((COL + 1)) "$ROW"
  expect_run "cd '$demo/docs'"
  shot cd                                # 06
  cwd_is "$demo/docs"

  # Behind something typed it does not run.
  fresh
  run 'll'
  wait_for_input
  PROMPTS_SEEN=$(prompt_count)
  type_text 'echo '
  double_click_link $((COL + 1)) "$ROW"
  sleep_ms 500
  shot typed                             # 07
  nothing_ran
  key ctrl+u

  # The palette pastes, and runs a command at an empty prompt.
  fresh
  key ctrl+shift+r
  type_text 'echo hello'
  sleep_ms 300
  shot palette                           # 08
  key Return
  sleep_ms 300
  shot palette-pasted                    # 09
  nothing_ran
  key ctrl+u
  sleep_ms 200
  PROMPTS_SEEN=$(prompt_count)
  key ctrl+shift+r
  type_text 'echo hello'
  sleep_ms 300
  key ctrl+Return
  expect_run 'echo hello'
  sleep_ms 300
  shot palette-rerun                     # 10
  history_expect 'map(select(.command == "echo hello")) | length == 2'

  # The same with something typed.
  wait_for_input
  PROMPTS_SEEN=$(prompt_count)
  type_text 'echo typed '
  key ctrl+shift+r
  type_text 'echo hello'
  sleep_ms 300
  key ctrl+Return
  sleep_ms 300
  nothing_ran
  key ctrl+u

  # A command that wraps.
  run 'clear'
  run "echo $(printf 'long-%.0s' {1..24})"
  shot wrapped                           # 11
  close_terminal
  history_expect 'map(select(.command | contains("long-long"))) | length == 1'
}
