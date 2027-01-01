# Output of `kubectl`, through an alias: links, states, counts, and the menu of a resource.
#@size 120x34
#@option links.kubectl_live=false
. "$HERE/kube-lib.sh"
kube_setup
run 'alias ku=kubectl; clear'
run 'ku get pods'
hover 110 30
shot pods                              # 01
at_kubectl web-8c2a 'get pods'
open_menu $((COL + 2)) "$ROW"
sleep_ms 200
shot menu                              # 02
# This is only put at the prompt.
key x
pasted "kubectl delete pod 'web-8c2a'"
nothing_ran
! grep -q '^delete' "$HOME_DIR/kubectl.log" || fail 'something was deleted'
sleep_ms 300
shot delete                            # 03
key ctrl+c
wait_for_prompt
hover 110 30
double_click_link $((COL + 2)) "$ROW"
ran_kubectl 'describe pod web-8c2a'
ran "kubectl describe pod 'web-8c2a'"

run 'clear'
run 'ku describe pod web-8c2a'
at_kubectl node-a 'describe pod web-8c2a'
hover $((COL + 2)) "$ROW"
sleep_ms 400
shot describe                          # 04
run 'clear'
run 'ku get pods -A'
at_kubectl dns-0 'get pods -A'
open_menu $((COL + 1)) "$ROW"
sleep_ms 200
key l
ran_kubectl 'logs dns-0 -n infra'
ran "kubectl logs 'dns-0' -n 'infra'"
hover 110 30
shot all-namespaces                    # 05
run 'clear'
run 'ku get pods -o wide'
run 'ku get no'
run 'ku get events'
hover 110 30
shot wide-nodes-events                 # 06
# The same text from something else is only text.
run 'clear'
run 'kubectl get pods > pods.txt; clear'
run 'cat pods.txt'
hover 110 30
shot not-kubectl                       # 07
hover 2 5
shot not-kubectl-hover                 # 08
same 07-not-kubectl 08-not-kubectl-hover
live_is 0
