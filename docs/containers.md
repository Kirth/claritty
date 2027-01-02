# Shells in containers

`kubectl exec -it web-0 -- sh` opens a shell that knows nothing of Claritty. It is often a plain `sh`, which
has none of the hooks the [shell integration](shell-integration.md) uses, and nothing can be installed there.
What every shell has is a prompt, so that does the reporting. Then the commands in the container have
[blocks](scopes.md), `ls`, `grep` and `find` have links, a double click on a directory goes there, and
[files](#files) open on your desktop.

This is done for `kubectl exec`, `docker exec` and `podman exec` with `-i` and `-t`, if the command is `sh`,
`ash`, `dash` or `bash`, also on hosts reached with `ssh` that have the integration. The prompt is changed to
something that says where you are:

```
web-7d9f-clzhw:/etc #
web-7d9f-clzhw/sidecar:/etc #      with `-c sidecar`
app:/etc #                         the name of a container of docker
```

## How

The shell is started with a script as an argument, about 1.2 KB:

```
kubectl exec -it web-0 -- sh -c 'SCRIPT' sh ID NAME
```

It sets `PS1`, `PS2`, and for bash `PROMPT_COMMAND`, and replaces itself with the shell you asked for.
No file is written, and no program but `uname`, `id`, `readlink` and `printf` runs.

- **The script is in audit logs** of the cluster and of `docker events`, in place of the plain `sh`.
- With `-l`, `sh` and `dash` read `/etc/profile` and `~/.profile` in the script, before they start. Variables
  from there are kept, aliases and functions are not. For bash nothing changes.
- A prompt that startup files of bash set is replaced as well.
- `docker run`, `kubectl debug` and `kubectl attach` are not changed: their command stays with the container.
  Neither are `zsh`, `fish` and `ksh`, nor an `exec` with options for the shell other than those of a login
  or interactive one.
- Without a shell in the image nothing is different: there is the same error.

## What is not known

Only bash 4.4 and later says when a command starts. For the others Claritty takes the line feed after you
pressed Enter for it, and reads the command from the screen.

- Commands that span several lines have a block, but it is not known what they are, so there are no links
  that need to know.
- Lines typed ahead while a command was running may not have a command either.
- Time is measured from Enter, which is the same but for slow connections.
- Paths are not [completed](completion.md).

The [confirmation in production](production.md) works there, as in every shell without the integration: the
terminal holds Enter back.

## Files

As for [other machines](remote-files.md), a second connection checks paths, and opens and saves files. Here it
is a second `exec` into the same container, started when the pointer rests on a path, or you open one:

```
kubectl exec -i --context=dev --namespace=shop web-7d9f-clzhw -- sh -c 'eval "$(dd …)"'
```

The agent comes over its input. It is not in the audit log, only that there was another `exec`, and the files
are not either. It ends after 10 minutes without use, and with the shell.

- **Never in production.** If the context or the host is [production](production.md) there is no second
  `exec`. Links stay unverified, and nothing opens on the desktop. Without any rules for production nothing
  is, so set `production.kube_contexts`.
- It goes where the `kubectl` or `docker` that is running in the terminal goes, with its options for that, its
  environment and its directory. If these have options Claritty does not know, there is no connection.
  Output can forge names, but they have to agree with what is running.
- On another host there is nothing to look at, only what the shell there reported. Then the names of the
  context, namespace, pod and container are used, if they are plain, and `KUBECONFIG` if its files are in
  `~/.kube`. If `kubectl` had `--kubeconfig`, `--server`, `--as` and the like, or `docker` options in front of
  `exec`, there is no connection.
- For `kubectl exec deploy/web` the pod is the one whose name the shell has for a host name.
- The context has to be known, from the arguments or the configuration.
- There is none for a container in another one, with `sudo kubectl`, or after `su` in the container, nor on
  systems other than Linux.
- It can do what you can in there: nothing in a read-only file system. An image without `dd`, `stat` or
  `sha256sum` can do less, see [remote files](remote-files.md).

## Configuration

```toml
[scopes]
container_integration = true
container_exclude = []          # Contexts and containers, like "prod-*".
```

Patterns are compared with the context for `kubectl`, and with the container as you typed it for `docker` and
`podman`. Both apply to shells that are started afterwards. There is no second connection either for what is
excluded. `links.remote_files = false` turns only that off. For one command, `command kubectl exec …` does without.

## Tests

`cargo test -p alacritty containers` has every shell there is on this machine inside of every other one.
`scripts/test-containers.sh` does it with real containers, and with pods of a cluster that it starts in one.
