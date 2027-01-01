# Helpers for the kubectl* scenarios, sourced by them. `kubectl` is a script with a small cluster of its
# own. It writes down how it was called, and is slow to answer in JSON if there is a file `slow`.

. "$HERE/remote-lib.sh"

# fake_kubectl FILE HOME: the program, and the configuration in a home directory.
fake_kubectl() {
  mkdir -p "$2/.kube"
  printf 'current-context: dev\ncontexts:\n- context:\n    namespace: shop\n  name: dev\n' > "$2/.kube/config"
  { printf '#!%s\n' "$(command -v bash)"; cat <<'SCRIPT'; } | program "$1"
echo "$*" >> "$HOME/kubectl.log"
all=" $* "
# table COLUMNS: lines with cells separated by `|`, padded like kubectl does.
table() {
  awk -F'|' '{ n = NF; for (i = 1; i <= n; i++) { c[NR, i] = $i; if (length($i) > w[i]) w[i] = length($i) } f[NR] = n }
    END { for (r = 1; r <= NR; r++) { s = ""; for (i = 1; i <= f[r]; i++) s = s (i < f[r] ? sprintf("%-" (w[i] + 3) "s", c[r, i]) : c[r, i]); print s } }'
}
container() { echo "{\"name\": \"web\", \"ready\": $1, \"restartCount\": $2, \"state\": {$3}$4}"; }
pod() {
  echo "{\"kind\": \"Pod\", \"metadata\": {\"name\": \"$1\", \"creationTimestamp\": \"$(date -u -d '3 days ago' +%FT%TZ)\",
    \"ownerReferences\": [{\"kind\": \"ReplicaSet\", \"name\": \"web-7d9\"}]},
    \"spec\": {\"nodeName\": \"node-a\", \"containers\": [{\"name\": \"web\", \"image\": \"registry.example/web:1.4\"}]},
    \"status\": {\"phase\": \"Running\", \"podIP\": \"10.1.0.7\", \"containerStatuses\": [$2]}}"
}
case $all in
  *'=json '*)
    [ ! -e "$HOME/slow" ] || sleep 1
    [ ! -e "$HOME/broken" ] || { echo 'Unable to connect to the server: no route to host' >&2; exit 1; }
    case $all in
      *' events '*)
        echo "{\"items\": [{\"type\": \"Warning\", \"reason\": \"BackOff\", \"message\": \"Back-off restarting failed container\",
          \"lastTimestamp\": \"$(date -u -d '4 minutes ago' +%FT%TZ)\"}]}" ;;
      *' web-7d9f '*) pod web-7d9f "$(container true 0 '"running": {}')" ;;
      *) pod web-5b1e "$(container false 9 '"waiting": {"reason": "CrashLoopBackOff"}' \
          ", \"lastState\": {\"terminated\": {\"reason\": \"Error\", \"exitCode\": 1, \"finishedAt\": \"$(date -u -d '4 minutes ago' +%FT%TZ)\"}}")" ;;
    esac ;;
  *' get events '*)
    table <<'END'
LAST SEEN|TYPE|REASON|OBJECT|MESSAGE
4m|Warning|BackOff|pod/web-8c2a|Back-off restarting failed container
6m|Normal|Scheduled|pod/web-7d9f|Successfully assigned shop/web-7d9f to node-a
9m|Warning|FailedMount|pod/load-x|MountVolume.SetUp failed for volume "data"
END
    ;;
  *' -A '*)
    table <<'END'
NAMESPACE|NAME|READY|STATUS|RESTARTS|AGE
shop|web-7d9f|1/1|Running|0|3d
shop|web-8c2a|0/1|ImagePullBackOff|0|3d
infra|dns-0|1/1|Running|7 (2h ago)|90d
infra|proxy-x|0/1|ContainerCreating|0|4s
END
    ;;
  *' wide '*)
    table <<'END'
NAME|READY|STATUS|RESTARTS|AGE|IP|NODE|NOMINATED NODE|READINESS GATES
web-7d9f|1/1|Running|0|3d|10.1.0.7|node-a|<none>|<none>
web-8c2a|0/1|OOMKilled|3 (1m ago)|3d|10.1.0.8|node-b|<none>|<none>
END
    ;;
  *' get no '*)
    table <<'END'
NAME|STATUS|ROLES|AGE|VERSION
node-a|Ready|control-plane|90d|v1.31.0
node-b|NotReady|<none>|90d|v1.31.0
node-c|Ready,SchedulingDisabled|<none>|90d|v1.31.0
END
    ;;
  *' get '*)
    table <<'END'
NAME|READY|STATUS|RESTARTS|AGE
api-0|1/2|Running|0|9d
load-x|0/1|Pending|0|5s
web-5b1e|1/1|Running|8 (10m ago)|3d
web-7d9f|1/1|Running|0|3d
web-8c2a|0/1|CrashLoopBackOff|12 (3m ago)|3d
web-9e0b|0/1|Init:Error|1 (9s ago)|12s
worker-1|1/1|Terminating|0|3d
END
    ;;
  *' describe '*)
    cat <<'END'
Name:             web-8c2a
Namespace:        shop
Service Account:  web
Node:             node-a/10.0.0.5
Status:           Running
IP:               10.1.0.8
Controlled By:    ReplicaSet/web-7d9
Containers:
  web:
    Image:          registry.example/web:1.4
    Restart Count:  12
Volumes:
  config:
    Type:      ConfigMap (a volume populated by a ConfigMap)
    Name:      web-config
  data:
    Type:       PersistentVolumeClaim (a reference to a PersistentVolumeClaim)
    ClaimName:  web-data
Events:
  Type     Reason     Age   From     Message
  ----     ------     ----  ----     -------
  Normal   Scheduled  3d    kubelet  Successfully assigned shop/web-8c2a to node-a
  Warning  BackOff    4m    kubelet  Back-off restarting failed container
END
    ;;
  *) echo done ;;
esac
SCRIPT
}

kube_setup() {
  fake_kubectl "$STATE/bin/kubectl" "$HOME_DIR"
  links_setup
  run 'true'
  run 'clear'
}

# at_kubectl TEXT ARGUMENTS: where some text is in the output. Sets COL and ROW.
at_kubectl() { find_output "$1" "HOME='$STATE/find'; mkdir -p \"\$HOME\"; '$STATE/bin/kubectl' $2"; }

# live_calls [HOME]: how often Claritty asked by itself.
live_calls() { grep -c -- '--output=json' "${1:-$HOME_DIR}/kubectl.log" || true; }
live_is() { [ "$(live_calls "${2:-}")" = "$1" ] || fail "$(live_calls "${2:-}") calls instead of $1"; }

# ran_kubectl ARGUMENTS: wait for a call like this.
ran_kubectl() { wait_until "kubectl $1" grep -qxF -- "$1" "$HOME_DIR/kubectl.log"; }
