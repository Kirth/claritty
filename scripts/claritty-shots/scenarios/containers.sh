# A shell in a pod, and one in a container of docker: blocks, links, files, and what production changes.
#@size 120x30
#@option status_bar.enabled=true
#@option production.kube_contexts=["prod-*"]
. "$HERE/container-lib.sh"
links_files
# For `with-terminal`.
remote_hosts jump-1
containers web-7d9f app
exec_program "$STATE/bin/kubectl"
exec_program "$STATE/bin/docker"
kube_context dev
desktop
restart
LS='ls -lgo --time-style=long-iso'

run 'kubectl exec -it web-7d9f -- sh'
run 'cd demo'
run 'ls'
run 'cat missing'
run 'echo it works'
sleep_ms 300
shot blocks                            # 01
run 'clear'
run "$LS"
find_output README.md "$LS"
hover 110 25
connections_are 0
shot none                              # 02
hover $((COL + 1)) "$ROW"
sleep_ms 1500
shot card                              # 03
differ 02-none 03-card
connections_are 1
grep -q '^kubectl exec -i --context=dev --namespace=shop web-7d9f -- sh -c ' "$HOME_DIR/exec.log" \
  || fail "$(cat "$HOME_DIR/exec.log")"
open_menu $((COL + 1)) "$ROW"
sleep_ms 200
shot menu                              # 04
key Escape
open_there README.md "$LS"
echo 'saved here' > "$COPY"
has "$(container_home web-7d9f)/demo/README.md" 'saved here'
sleep_ms 300
shot uploaded                          # 05
connections_are 1
# A double click on a directory goes there.
find_output docs "$LS"
before=$(prompts)
double_click_link $((COL + 1)) "$ROW"
wait_until 'cd' _more_prompts "$before"
sleep_ms 200
run 'pwd > ~/cwd'
[ "$(cat "$(container_home web-7d9f)/cwd")" = "$(container_home web-7d9f)/demo/docs" ] || fail 'not in docs there'
run 'exit'
run 'clear'

run 'docker exec -it app bash'
run 'cd demo'
run 'clear'
run "$LS"
rest_on README.md "$LS"
shot docker                            # 06
connections_are 2
run 'exit'
run 'clear'

# Nothing but what is typed runs in production.
kube_context prod-eu-1
run 'true'
run 'clear'
run 'kubectl exec -it web-7d9f -- sh'
run 'cd demo'
run 'clear'
run "$LS"
rest_on README.md "$LS"
shot production                        # 07
connections_are 2
# It asks before something risky, though the shell knows nothing of that.
touch "$(container_home web-7d9f)/demo/junk"
type_text 'rm -rf junk'
key Return
sleep_ms 600
[ -e "$(container_home web-7d9f)/demo/junk" ] || fail 'it ran without a confirmation'
shot held                              # 08
key Return
wait_until 'the confirmed command' test ! -e "$(container_home web-7d9f)/demo/junk"
rm -rf "$CONTAINERS"
