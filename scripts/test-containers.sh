#!/bin/sh
# Test shells in containers, and the connection for links to files in them, with real ones: Docker
# containers with the shells of several ages, and pods of a cluster that runs in one.
#
#   scripts/test-containers.sh [TEST_BINARY]
#
# Without the test binary of `alacritty` it is built. Needs docker. What it starts has names with
# `claritty-containers-` and is removed in the end. No cluster but its own is used.
set -eu
cd "$(dirname "$0")/.."
if [ $# = 0 ]; then
  set -- "$(cargo test -p alacritty --no-run --message-format=json \
    | grep -o '"executable":"[^"]*/deps/alacritty-[^"]*' | cut -d '"' -f 4 | tail -n 1)"
fi
name=claritty-containers-$$
k3s=rancher/k3s:v1.37.4-k3s1
work=$(mktemp -d)
started=
# shellcheck disable=SC2086
trap 'docker rm -f $started > /dev/null 2>&1; rm -rf "$work"' EXIT
trap 'exit 1' INT TERM

lines=
add() { lines="$lines${lines:+
}$1"; }

for image in alpine:3 debian:10 centos:7; do
  id=${image%%:*}
  started="$started $(docker run -d --name "$name-$id" "$image" sleep 3600)"
  add "docker exec -it $name-$id sh|docker exec -i $name-$id"
done
add "docker exec -it $name-debian bash|docker exec -i $name-debian"
add "docker exec -u nobody -it $name-debian sh -l|docker exec -u nobody -i $name-debian"

# `kubectl` is the one in the container of the cluster, with the configuration there.
started="$started $(docker run -d --privileged --name "$name-k3s" --tmpfs /run --tmpfs /var/run "$k3s" server \
  --disable traefik,metrics-server,servicelb --disable-helm-controller --snapshotter=native)"
mkdir "$work/bin"
cat > "$work/bin/kubectl" <<END
#!/bin/sh
terminal=
[ ! -t 0 ] || terminal=-t
# Not \`exec\`: the program in the foreground is kubectl.
docker exec -i \$terminal "$name-k3s" kubectl "\$@"
END
chmod +x "$work/bin/kubectl"
PATH=$work/bin:$PATH
# wait_for COMMAND...
wait_for() {
  tries=0
  until "$@" > /dev/null 2>&1; do
    tries=$((tries + 1))
    [ $tries -lt 150 ] || { echo "timeout: $*" >&2; "$@" >&2; exit 1; }
    sleep 1
  done
}
wait_for kubectl get serviceaccount default
docker save alpine:3 debian:10 | docker exec -i "$name-k3s" ctr images import - > /dev/null
kubectl apply -f - > /dev/null <<'END'
apiVersion: apps/v1
kind: Deployment
metadata: { name: web }
spec:
  selector: { matchLabels: { app: web } }
  template:
    metadata: { labels: { app: web } }
    spec:
      terminationGracePeriodSeconds: 0
      containers:
      - { name: small, image: "alpine:3", imagePullPolicy: Never, command: [sleep, "3600"] }
      - { name: large, image: "debian:10", imagePullPolicy: Never, command: [sleep, "3600"] }
END
wait_for kubectl rollout status deploy/web --timeout=1s
pod=$(kubectl get pods -o name)
pod=${pod#pod/}
add "kubectl exec -it $pod -- sh|kubectl exec -i $pod --"
add "kubectl exec -it $pod -c large -- bash|kubectl exec -i $pod -c large --"
add "kubectl --context default -n default exec -it deploy/web -c large -- /bin/sh|kubectl exec -i $pod -c large --"

CLARITTY_ALLOW_MISSING_SHELLS=1 CLARITTY_TEST_CONTAINERS=$lines "$1" --exact --ignored --nocapture \
  claritty::shell_integration::tests::containers::real_containers
