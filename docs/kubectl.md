# kubectl

The output of `kubectl get`, `get events` and `describe` has links to resources, like the output of
`ls` has links to files. It is one of the [command helpers](helpers.md), and needs the
[shell integration](shell-integration.md).

An alias like `ku` is known from what the shell reports. `k`, `ku`, `kubecolor` and `oc` count as `kubectl`
without that as well, see `links.kubectl_names`. The same text from any other command, like `cat`, is only
text.

## What is a link

- `get`: the name in every row, also with `-A`, `-o wide`, `-o name`, `--show-labels`, `--no-headers`, `-w` and
  several kinds at once. The `NODE` column leads to the node, and IP addresses can be copied. With
  `-o custom-columns` only the names, if `NAME` is the first column. Nothing with `-o yaml`, `json`, `jsonpath`
  and the like.
- `get events`: the `OBJECT` column.
- `describe`: the node, the owner, the service account, config maps, secrets and claims of volumes. Images and
  selectors can be copied. What is not recognised is no link.

A double click runs `kubectl describe`. The right mouse button opens the menu:

- Describe, logs (also of the previous container, or followed), the YAML and the events run right away, if
  nothing was typed at the prompt and `links.execute` is on. The [confirmation in
  production](production.md) applies as if they had been typed.
- Everything that ends with `…` is only put at the prompt, and never run: a shell, edit, delete, restart, scale,
  cordon, drain, port-forward, and the YAML of a secret.

### Where commands go

A block keeps the context, namespace and `KUBECONFIG` of the time it was printed. If the prompt has others by
now the command gets `--context`, `-n` and `--kubeconfig`, otherwise it stays short. If `KUBECONFIG` was
changed and it is not known to what, nothing can be done but to copy names. The context is only known if the
scripts could read it from the configuration. Without it, only what was written in the command is carried
over.

Commands with `--server`, `--user`, `--cluster`, `--token` or `--as`, and with variables other than `KUBECONFIG`
in front, have no links, since what they reached cannot be repeated from what is known.

## Colours and counts

States that need attention have a tint, red for what is broken and yellow for what is on its way or only
partly there. The text stays as it was. The count next to the command (`14 pods · 2 failing · 1 pending`) is of
what was printed. `links.kubectl_restarts` is how many restarts of a pod are too many, and
`links.kubectl_marks = false` turns all of this off.

## Live details

Once the pointer rests on a resource, Claritty asks the cluster and shows the state, containers, last exit and
the latest events in the card. If the state is not what was printed the card says so. The output never
changes.

What runs is `kubectl get <kind> <name> --output=json --request-timeout=5s` with the namespace and context, and
for most kinds `kubectl get events` for that one object. This is all that ever runs by itself:

- only after the pointer was there for 400 ms, and one at a time. A newer one ends the one before.
- An answer is used for 6 seconds (`links.kubectl_cache`).
- After an error that context is left alone for a minute. That includes missing permissions.
- It is ended after 8 seconds, or if it prints more than 2 MiB.
- No shell is involved. Names that are not valid in Kubernetes are not used.
- **Secrets are never read**, and values of environment variables are never shown.

Output can claim anything about the shell it comes from, and a configuration for `kubectl` can name programs to
run. So only `~/.kube/config`, files below `~/.kube` and the `KUBECONFIG` Claritty itself was started with are
used. There are no live details for other files, with `sudo`, inside of containers and shells of other users, or
if the context is not known. The card says why, once.

`kubectl` can need a login. Claritty gives it no terminal and no input, but a plugin for credentials may still
open a browser. If yours does, set `links.kubectl_live = false`.

### On other machines

Over `ssh`, `kubectl` runs on the machine the output is from, with the [connection for
files](remote-files.md). Without that connection the card has only what was printed. The same rules apply
there, with the `~/.kube` of that machine. The connection does one thing at a time, so looking at files can
wait for a slow cluster.

## Limits

- Columns are found by the headings. If a custom resource has a column with an unusual heading its state is not
  marked.
- With `--no-headers` only the name, and states in the first columns that look like one, are known.
- Shell functions around `kubectl` are not recognised, and neither are pipelines with anything but the filters
  listed for [other helpers](helpers.md#adding-a-helper).
- `logs` is only in the menu. Its output is read like any other.
