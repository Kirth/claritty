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
