# Commands that print tables, for the table* scenarios. Sourced after `links.sh`.

# print_table NAME: a shell function of that name prints the rest of the input.
print_table() {
  mkdir -p "$HOME_DIR/tables"
  cat > "$HOME_DIR/tables/$1"
  run_in_term "$1() { cat ~/tables/$1; }"
}

tables() {
  links_setup
  print_table pods <<'TABLE'
NAME                     READY   STATUS             RESTARTS       AGE
web-7d9f8c6b5-abcde      1/1     Running            0              5d3h
web-7d9f8c6b5-fghij      0/1     CrashLoopBackOff   12 (3m ago)    45m
api-5f6d7c8b9-klmno      2/3     Running            1 (2d4h ago)   120d
api-5f6d7c8b9-pqrst      3/3     Running            0              3h45m
cache-0                  1/1     Running            0              45s
cache-1                  0/1     Pending            0              12s
db-0                     1/1     Running            2 (9d ago)     80d
TABLE
  print_table disks <<TABLE
Filesystem      Size  Used Avail Use% Mounted on
/dev/nvme0n1p2  468G  312G  133G  $(printf '\033[33m')71%$(printf '\033[0m') /
tmpfs            16G  2.1M   16G   1% /run
/dev/nvme0n1p1  511M   33M  479M   7% /boot
/dev/sda1       1.8T  1.6T  140G  $(printf '\033[31m')92%$(printf '\033[0m') /mnt/data
/dev/sdb1       4.0G  120M  3.7G   4% /mnt/my files
TABLE
  print_table containers <<'TABLE'
CONTAINER ID   IMAGE                      COMMAND                  CREATED             STATUS                       PORTS                                                                          NAMES
1a2b3c4d5e6f   registry.example/web:1.27  "/docker-entrypoint.…"   2 days ago          Up 2 days                    0.0.0.0:8080->80/tcp, [::]:8080->80/tcp, 0.0.0.0:8443->443/tcp                prod-web-1
2b3c4d5e6f7a   redis:7                    "docker-entrypoint.s…"   About an hour ago   Up About an hour (healthy)   6379/tcp                                                                       demo-cache
3c4d5e6f7a8b   demo:latest                "sleep infinity"         3 minutes ago       Up 3 minutes                                                                                                demo-sleep
TABLE
  print_table files <<'TABLE'
NAME          SIZE  NOTE
README.md     120   the first thing to read
docs          4096  a directory
nothing-here  1     is not there
TABLE
  print_table everything <<'TABLE'
NAME                READY   STATUS    RESTARTS   AGE
pod/web-7d9f-abcde  1/1     Running   0          5d
pod/web-7d9f-fghij  1/1     Running   0          3h

NAME                 TYPE        CLUSTER-IP      EXTERNAL-IP   PORT(S)   AGE
service/kubernetes   ClusterIP   10.96.0.1       <none>        443/TCP   120d
service/web          ClusterIP   10.96.120.31    <none>        80/TCP    5d
TABLE
  run_in_term clear
}

toggle_table() { key ctrl+shift+t; sleep_ms 400; }
# Without having to wait for frames in between.
type_filter() { type_text "$1"; sleep_ms 300; }

# on_clipboard TEXT: what the panel copied, without line feeds at the end.
on_clipboard() {
  start_in_term "clear; cat > ../pasted"
  sleep_ms 200
  key ctrl+shift+v Return ctrl+d
  wait_for_prompt
  # A copied table ends with a line feed of its own.
  [ "$(cat "$STATE/home/pasted")" = "$1" ] || {
    cat -A "$STATE/home/pasted" >&2
    fail 'the clipboard holds something else'
  }
}
