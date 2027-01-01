# `kubectl` on another host: the same links, and the cluster is asked from there.
#@size 120x30
#@option scopes.remote_motd=false
. "$HERE/kube-lib.sh"
links_files
remote_hosts jump-1
there=$(remote_home jump-1)
fake_kubectl "$HOME_DIR/hosts/bin/kubectl" "$there"
# Only to find text.
fake_kubectl "$STATE/bin/kubectl" "$STATE/find"
run "PS1=\${PS1/'\\w'/'\\W'}"
run 'clear'
enter jump-1
run 'alias ku=kubectl; clear'
run 'ku get pods'
at_kubectl web-5b1e 'get pods'
hover $((COL + 2)) "$ROW"
sleep_ms 3000
shot card                              # 01
live_is 2 "$there"
[ ! -e "$HOME_DIR/kubectl.log" ] || fail 'it was asked from here'
open_menu $((COL + 2)) "$ROW"
sleep_ms 200
shot menu                              # 02
key Return
wait_until 'describe over there' grep -q '^describe pod web-5b1e$' "$there/kubectl.log"
wait_for_input
sleep_ms 300
# A file that could be from anyone.
run 'cp ~/.kube/config ~/other; export KUBECONFIG=~/other; clear'
run 'ku get pods'
hover 110 25
hover $((COL + 2)) "$ROW"
sleep_ms 1500
shot other-config                      # 03
live_is 2 "$there"
