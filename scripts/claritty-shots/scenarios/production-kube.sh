# A Kubernetes context that is production, in a shell on this machine.
#@size 110x24
#@option prompt.managed=true
#@option blocks.context_rows=true
#@option status_bar.enabled=true
#@option production.kube_contexts=["prod-*"]
. "$HERE/production-lib.sh"
production_programs
printf '#!%s\necho "$*" >> "$HOME/kubectl.log"; echo done\n' "$(command -v bash)" | program kubectl
context() {
  printf 'current-context: %s\ncontexts:\n- context:\n    namespace: shop\n  name: %s\n' "$1" "$1" \
    > "$HOME_DIR/.kube/config"
}
log=$HOME_DIR/kubectl.log
context staging-1
only_scripts kubectl
run 'clear'
run 'kubectl delete pod web-0'
[ -s "$log" ] || fail 'asked outside of production'
context prod-eu-1
run 'true'
run 'kubectl get pods'
wait_for_input
sleep_ms 300
shot context                             # 01
rm "$log"
type_text 'kubectl delete pod web-0'
key Return
sleep_ms 600
[ ! -e "$log" ] || fail 'the command ran without a confirmation'
shot held                                # 02
PROMPTS_SEEN=$(prompt_count)
key Return
wait_for_prompt
[ -s "$log" ] || fail 'the command did not run once it was confirmed'
wait_for_input
sleep_ms 300
shot confirmed                           # 03
