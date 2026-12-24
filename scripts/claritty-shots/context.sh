# Helpers for the context-* and prompt-managed* scenarios, sourced by them.

. "$HERE/links.sh"

run() { wait_for_input; run_in_term "$1"; }

# Two repositories, ~/demo and ~/other, both on `main`, and a Kubernetes configuration.
context_files() {
  repository
  mkdir -p "$HOME_DIR/other/src" "$HOME_DIR/.kube"
  printf 'x\n' > "$HOME_DIR/other/README.md"
  demo=$HOME_DIR/other repository
  cat > "$HOME_DIR/prod.yaml" <<'EOF'
apiVersion: v1
contexts:
- context:
    cluster: eu
    namespace: web
  name: eu-prod
current-context: eu-prod
EOF
}

# The context rows and their chips while the usual things happen. The shell has the managed prompt.
context_scenario() {
  context_files
  run 'cd ~/demo'
  run 'clear'
  run 'git status -s'
  run 'ls docs'
  run 'git switch -q -c fix/damage'
  run 'ls missing'
  run 'cd ../other'
  run 'ls'
  shot rows                              # 01, like in the mockup

  run 'export AWS_PROFILE=staging'
  run 'export IN_NIX_SHELL=impure'
  run 'export KUBECONFIG=~/prod.yaml'
  run 'unset AWS_PROFILE KUBECONFIG IN_NIX_SHELL'
  shot badges                            # 02

  # Clearing takes the rows along, and the next prompt has one again.
  run 'clear'
  wait_for_input
  shot clear                             # 03
  run 'true'
  key ctrl+l
  sleep_ms 300
  shot ctrl-l                            # 04
  key ctrl+l
  sleep_ms 300
  shot ctrl-l-again                      # 05
  same 04-ctrl-l 05-ctrl-l-again

  # Into the history and back.
  run 'cd ~/demo'
  run 'seq 40'
  shot bottom                            # 06
  mouse_move_cell 90 15
  scroll 5
  shot scrolled                          # 07
  scroll -5
  shot scrolled-back                     # 08
  same 06-bottom 08-scrolled-back
}

# Everything at once, as it is without any configuration: managed prompt, context rows and status
# bar. Also needs `status-bar-lib.sh`.
context_status_scenario() {
  context_files
  bar_repository Computer/alacritty claritty
  run 'cd ~/Computer/alacritty'
  run 'echo x > a; echo x > b; echo x > new'
  run 'clear'
  run 'git status -s'
  run 'sleep 1.2'
  wait_for_input
  sleep_ms 600
  shot idle                              # 01

  # Each of these is a badge in the bar and a chip on a row.
  run 'export IN_NIX_SHELL=impure'
  run 'export AWS_PROFILE=staging'
  wait_for_input
  sleep_ms 400
  shot badges                            # 02
  run 'export KUBECONFIG=~/prod.yaml'
  wait_for_input
  sleep_ms 400
  shot production                        # 03
  differ 02-badges 03-production

  # A click on `Computer` in the bar.
  PROMPTS_SEEN=$(prompt_count)
  bar_click 60
  ran "cd '$HOME_DIR/Computer'"
  mouse_move_cell 90 15
  sleep_ms 400
  shot breadcrumb                        # 04
  cwd_is "$HOME_DIR/Computer"

  # The bar has a row of its own.
  lines_are "$GRID_LINES"
  run 'tput lines > "$HOME/lines"'
  [ "$(cat "$HOME_DIR/lines")" = "$GRID_LINES" ] || fail "tput says $(cat "$HOME_DIR/lines") lines, not $GRID_LINES"

  run 'cd ~/Computer/alacritty'
  run 'unset IN_NIX_SHELL AWS_PROFILE KUBECONFIG'
  run 'clear'
  run 'git switch -q -c fix/damage'
  run 'ls missing'
  wait_for_input
  sleep_ms 600
  shot branch                            # 05
}
