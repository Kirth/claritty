# Shells in containers of another host.
#@size 120x30
#@option scopes.remote_motd=false
. "$HERE/container-lib.sh"
links_files
remote_hosts jump-1
there=$(remote_home jump-1)
containers web-7d9f app
exec_program "$HOME_DIR/hosts/bin/kubectl"
exec_program "$HOME_DIR/hosts/bin/docker"
kube_context dev "$there"
restart
LS='ls -lgo --time-style=long-iso'
enter jump-1
run 'alias ku=kubectl; export KUBECONFIG=~/.kube/config; clear'
run 'ku exec -it web-7d9f -- sh'
run 'cd demo'
run "$LS"
clear_and_list() { run 'clear'; run "$LS"; }
clear_and_list
rest_on README.md "$LS"
shot card                              # 01
connections_are 1
run 'exit'
run 'clear'
run 'docker exec -it app sh'
run 'cd demo'
clear_and_list
rest_on README.md "$LS"
shot docker                            # 02
connections_are 2
run 'exit'
# A configuration that could be from anyone.
run 'cp ~/.kube/config ~/other; export KUBECONFIG=~/other'
run 'ku exec -it web-7d9f -- sh'
run 'cd demo'
clear_and_list
rest_on README.md "$LS"
shot other-config                      # 03
connections_are 2
rm -rf "$CONTAINERS"
