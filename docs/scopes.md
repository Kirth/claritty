# Scopes: shells inside of shells

`nix-shell`, `ssh jump-1`, `sudo -i` or `kubectl exec -it web-0 -- bash` start a shell that runs until
you leave it. To a terminal that is a single command which takes an hour. Claritty calls it a *scope*
and knows about the commands in it, as far as that shell reports them.

Scopes nest: the first shell of the window is at the bottom, and each one is opened by a command in
the one below it. For every scope Claritty knows its kind, where it is, and how it ended.

## What you see

- The block of the command that opened the scope is its header. It shows how long the scope has been
  open, and in the end how that went. Commands in the scope have blocks of their own.
- The first prompt in a scope and the first one after it have a
  [context row](shell-integration.md#context-rows) which says what happened: `entered nix shell`,
  `connected to jump-1`, `left jump-1`, `connection lost: jump-1`, `connection failed: jump-1`.
- Scopes on hosts that are [production](production.md) are red.
- What happens in a scope is a bit further to the right than what is around it, see
  [indentation](#indentation).
- The [status bar](status-bar.md) shows the host the innermost shell is on.
- [Files on other machines](remote-files.md) open from links in the output of `ssh`.
- The [history](history-search.md#scopes) has the commands of all scopes, also those on other hosts,
  with their output. `in:ssh`, `via:jump-1` and `as:root` search for them.

If a connection breaks while vim or tmux runs on the other side, nobody is left to restore the
terminal. Claritty does that when it learns that a scope did not end with its shell exiting while the
alternate screen is showing: it goes back to the normal screen, turns mouse reporting, focus events,
bracketed paste, application cursor keys and keypad, the kitty keyboard protocol, origin and insert
mode off, turns line wrapping and the cursor on, and resets the shape of the cursor, the scroll region
and the character set. The shell at the prompt then turns on what it needs. If the screen is still showing
after a shell that exited, as far as anybody can tell, that happens when the shell around it is back.

## Indentation

Every level is moved to the right by three quarters of a column, up to four levels. Lines along the
rows show where a scope starts and ends, the one of the innermost open scope is a bit brighter. The
command that opened a scope stays with the shell it was typed in, and rows keep their place once the
scope is closed.

- Only the picture is moved. Programs, copied text and the columns that mouse clicks report are the
  same as without it.
- Entering a scope must not resize the terminal, so the room is kept free at the right edge all the
  time: `indent` times `indent_levels` columns, rounded up, which are three by default. Windows with a
  size in `window.dimensions` are wider by that much. The map of commands is drawn there. `indent = 0.0` gives the columns back.
- Full-screen programs are not moved, and do not get the free columns either. That is about those on
  the alternate screen. Programs that draw all over the normal one can look jagged: if they go to the
  top and write over the lines without erasing them, rows of commands from before keep their place.
- What spans rows of several levels steps sideways between them, like rectangular selections and boxes
  made of line-drawing characters.

## Kinds

The [shell integration](shell-integration.md) puts functions around the commands that start shells.
They tell the terminal before and after, and run the program with the arguments and exit status it
would have had without them.

| Kind | Announced | Not announced | Commands inside are known |
| --- | --- | --- | --- |
| `ssh` | `ssh` to a host without a command | with a command, `-N`, `-T`, `-W`, `-f`, `-G`, `-O`, `-s`, `RequestTTY no`, hosts in `ssh_exclude` | if the shell there has the integration |
| `ssh` | `mosh` to a host without a command | with a command, hosts in `ssh_exclude` | no, mosh drops the marks |
| `nix` | `nix-shell`, `nix develop`, `nix shell`, also with `-c`/`--command` and only the name of a shell | `--run` or `-c` with other commands, `nix build` and all the rest | yes |
| `kube` | `kubectl exec`, `debug` and `attach` with `-i` and `-t` | without both, or with a command that is no shell | [for `exec`](containers.md) |
| `docker` | `docker` and `podman`: `exec` and `run` with `-i` and `-t` | without both, detached, with a command that is no shell, `docker compose` | [for `exec`](containers.md) |
| `sudo` | `sudo -i`, `sudo -s`, `sudo su`, `sudo bash` | with any other command, `-l`, `-e`, `-v`, `-b` | usually not, see below |
| `su` | `su`, `su - me` | `-c` | usually not, see below |
| `shell` | `bash`, `zsh`, `fish` without a script or command | everything else | yes |

A shell means `sh`, `ash`, `bash`, `dash`, `fish`, `ksh`, `mksh` or `zsh` with no arguments but those for
a login or interactive shell. `kubectl attach` and `docker run` without a command are taken for one, as
nobody can tell what they run.

Nothing is announced if the input or output is not a terminal, or if the function is not used:
`command ssh`, scripts, `xargs`. If you have a function of the same name in your
startup files, yours stays and nothing is wrapped. Aliases work, `alias k=kubectl` included.

What the functions change:

- `ssh` gets `-o ServerAliveInterval=15 -o ServerAliveCountMax=4` if the configuration for that host
  sets no interval, so that a dead connection ends after a minute. If neither `PermitLocalCommand`,
  `LocalCommand` nor `ControlPath` are configured, it also gets a `LocalCommand` that tells when it is
  connected. To find that out `ssh -G` runs first, for two seconds at most.
- `nix-shell` gets a `--command` that loads the integration, and plain `bash` an `--rcfile` that does
  the same after `~/.bashrc`. The others get it through environment variables, which are gone at the
  first prompt.
- `kubectl exec`, `docker exec` and `podman exec` get a script for the shell, see
  [containers](containers.md).
- `mosh`, `sudo`, `su` and everything else of `kubectl`, `docker` and `podman` get exactly what you typed, and
  an unchanged environment.

For `kubectl` the scope has the pod, container, namespace and context: from the arguments, or else the
current ones of the configuration (which is read, `kubectl` is not run for that).

### sudo and su

`sudo` does not pass the environment on, and `su -` does not either. So root's shell knows nothing of
Claritty, and what you do in it is one long command with one long output, that of the header. The history
records it as such. `su me` and `sudo -E -s` keep the environment, but the startup files of the other user
do not load the integration by themselves.

To have the commands in such a shell, load the script by hand or in its startup file, as for
[remote hosts](shell-integration.md#remote-hosts-tmux-and-nested-shells). Root can read the one in
the directory that `$CLARITTY_SHELL_INTEGRATION_DIR` has in your own shell; other users cannot, it is
private. The shell is then
recognized as that of the scope. The same works in containers.

### Shells nobody announced

If a shell reports a prompt while a command of another one is running, there is a scope as well: after
`command ssh host` for example, when the integration is loaded over there. Its kind and target are
guessed from the command line. When the outer shell shows its prompt again all scopes within are
closed, whatever the reason.

## Configuration

```toml
[scopes]
enabled = true          # Announce shells at all.
wrap_ssh = true         # ssh and mosh.
wrap_nix = true         # nix-shell, nix develop and nix shell.
wrap_kubectl = true
wrap_docker = true      # docker and podman.
wrap_sudo = true        # sudo and su.
keepalive = true        # Have ssh notice lost connections.
ssh_exclude = []        # Hosts for which ssh and mosh are left alone, like "router-*".
remote_integration = true
remote_exclude = []
container_integration = true   # See containers.md.
container_exclude = []
indent = 0.75           # Columns to move the rows of every level by, up to 4. 0 turns it off.
indent_levels = 4       # Levels after which rows are not moved any further.
```

`indent` and `indent_levels` apply right away, everything else to shells started afterwards. `bash`, `zsh` and `fish` only go with `enabled`. Patterns are
compared with the host as you typed it and with its address in the configuration of ssh; `mosh` only
knows the former. To do without for one command, use `command ssh …`.

`remote_integration` and `remote_exclude` are about loading the integration into shells on other hosts,
see [remote-integration.md](remote-integration.md).

## The sequences

All of them are `OSC 133 ; P ; k=scope ; WHAT=FACTS ST`. `FACTS` have the format and limits of those for
the [environment](shell-integration.md#environment).

| `WHAT`  | Sent | Facts |
| --- | --- | --- |
| `enter` | before a shell is started, by the one that starts it | `id`, `kind`, and optionally the ones below |
| `up`    | when the connection is made | `id` |
| `exit`  | after the shell is gone, by the one that started it | `id`, `status`, `reason` |
| `here`  | before every prompt, by the shell that shows it | `id`, `shell` (its name), `starts=0` if it does not report when commands start |
| `ready` | when the integration arrived on another host | `id`, `si`, `shell` |
| `ask`   | to learn how far a scope got, see [answers](#answers) | `id`, `n` |

Facts of `enter`:

| Key | Value |
| --- | --- |
| `parent` | `id` of the shell that sends this |
| `label` | How to call the scope, instead of a name made from the rest |
| `user`, `host`, `port` | Where it is, the host as it was typed |
| `addr` | `HostName` in the configuration of ssh |
| `via` | `ProxyJump`, up to 8 hosts separated by commas |
| `name` | Name of the Nix shell or program |
| `context`, `ns`, `pod`, `container` | Kubernetes; `container` also for docker |
| `si=0` | The shell will not report its commands |
| `up=0` | There is no connection yet, `up` follows |

- An `id` has up to 64 letters, digits, `-` and `_`, and should be random. A shell started by one of the
  functions finds its own in `CLARITTY_SI_SCOPE`. One without makes one up; the first shell that reports
  itself in an announced scope is the shell of that scope, whatever its `id`.
- `reason` is `exit`, `lost`, `failed`, `signal` or `unknown`. `lost` before there was an `up` counts as
  `failed`. The functions derive it from the status: 255 of `ssh` is `lost`, and 129, 137 and 143 are
  `signal`.
- `enter` only counts while a command runs in a shell that reported itself with `here`, and not on the
  alternate screen. There, `here` of an unknown shell does not count either.
- The first `id` a shell reported is always that of its scope, whatever is reported later. Up to four
  others are remembered as well.
- A closed scope whose `id` is heard of again while a command runs is opened again, with its kind and
  target. That is what `fg` does after `~^Z` in ssh or `suspend` in a shell. If the shells between the
  two were closed as well, they are opened once the inner one is left.

### Answers

`ask` is the only one with an answer. `n` is a number from 0 to 65535 that whoever asks makes up. A
program can ask and exit, so that a shell gets the answer as if it was typed. The line editors of shells
do not skip unknown reports, but insert or execute a part of them. So the answer consists of nothing but
cursor keys, which have no effect in an empty line: right (`ESC [ C`) is 1 and left (`ESC [ D`) is 0.

| Bits | Value, the highest bit first |
| --- | --- |
| 16 | `n` |
| 8 | how far it got: 0 is nowhere, 1 is connected, 2 is that the shell or what loads the integration reported |
| 8 | seconds since the connection was made, 255 at most |
| 1 | always 1 |

### Forged sequences

Any program can print these. They can add scopes, and thereby change what blocks, history and labels say,
until the next prompt of a shell further out. What they should not do is to have a shell on another host
look like one that is here. Nobody can tell for sure, so scopes, blocks and records of commands have a flag
(`is_uncertain`, `is_scope_uncertain`) for when the shell at the prompt may not be that of the scope:

- A scope was closed, and prompts show although the shell around it did not report itself.
- A shell reports itself, while no command runs, which is not the one of the scope.
- The scope around was uncertain when this one was opened.

It means that it is not known where commands run, which is not the same as here. The flag is gone once the
shell of the scope reports itself. The history does not store it.

A program that knows the `id` of an outer shell can still pretend to be that. These are never sent to other
hosts, but programs of the same user can read them from the environment of the shell.

## Limits

- At most 16 scopes are open at once, further ones are part of the command that started them. The last
  256 closed ones are remembered.
- 255 is also what ssh returns if the last command there did.
- The functions are not installed inside of tmux and screen, which keep the sequences to themselves.
- After a scope that nobody announced there is no context row.
- What a command prints after a scope it opened (`bash; make`) has a block of its own, with the same command.
- The history shortens names if those of all scopes around a command take more than 2 KB.
- Interactive programs that are left behind on the normal screen, like `fzf --height`, are not cleaned up
  after.
