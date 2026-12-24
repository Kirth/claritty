# Production

Some machines and clusters are the wrong place for a mistake. Claritty can be told which ones those are.
It then shows when commands run there, and asks before one that destroys something.

```toml
[production]
hosts = ["prod-*", "db-prod-*"]
kube_contexts = ["prod-*"]
```

Nothing is production until there are patterns here.

**This prevents accidents. It is not a security boundary.** It reads command lines, and there are many
ways to write one that it does not recognize. Whoever wants to get around it can.

## What counts

- `hosts` are compared with the host commands run on: as it was typed after `ssh`, its address in the
  configuration of ssh, and the two with `user@` in front. `*` is any text and `?` one character, upper
  and lower case are the same. Hosts on the way there do not count. Neither does a host that you went on
  from. `sudo -i`, a Nix shell or a container on a production host are production as well.
- `kube_contexts` are compared with the context of a shell opened by `kubectl exec`, and with the context
  that is active for the shell. The latter works on your own machine, too. There, only commands that use
  the context are risky: `kubectl`, `oc`, `helm`, `helmfile`, `flux`, `kustomize`, `velero`, and what
  matches `confirm`.
- A command sent somewhere else is judged by where it goes: `ssh prod-1 reboot`, `kubectl --context
  prod-1 delete …`.

`status_bar.warn_contexts` is the older option for contexts. Patterns in it count as `kube_contexts`, if
the list is not the one it has by default. Use `kube_contexts`.

## What it looks like

- The status bar is red and starts with `PRODUCTION` and the name of what matched.
- The line along the rows of that scope, the chip on the command that opened it and the managed prompt are
  red. [Context rows](shell-integration.md#context-rows) say `connected to prod-1 · production`.
- Commands from there have a red `prod` in the [history](history-search.md). `is:prod` finds them,
  `is:confirmed` those that were confirmed and `is:unguarded` those that were risky and ran without a
  question.

## Asking

When Enter is pressed on a risky command it does not run. It stays at the prompt, with a banner above:

    production · prod-1 — deletes files recursively · Enter to run, any other key to edit

Enter runs it. Any other key does what it always does, and Enter asks again after that. `Ctrl+C` clears the
line. Pasted commands, commands of several lines, and those run from the history are treated the same.

In bash, `Ctrl+O`, `Ctrl+X Ctrl+E` and `v` in vi mode run a line without Enter. So do keys you bound
yourself in any shell. A binding of your own for Enter, as some history and completion plugins have, is
left alone. If a risky command runs without a question, the banner says so afterwards, and it is marked in
the history.

| Rule | |
| --- | --- |
| `rm` | `rm` with `-r` or `-f`, or on everything in `/` |
| `dd` | `dd of=…` |
| `mkfs` | `mkfs`, `mkswap`, `wipefs -a`, `blkdiscard` |
| `partition` | `fdisk`, `parted` and the like, unless they only list |
| `shutdown` | `shutdown`, `reboot`, `poweroff`, `halt`, `init 0` |
| `systemctl` | `systemctl` `stop`, `restart`, `disable`, `mask`, `kill`, `isolate`, `reboot` |
| `service` | `service NAME` `stop` or `restart`, and `/etc/init.d` |
| `kill` | `kill -9`, `pkill`, `killall` |
| `kubectl` | `kubectl` `delete`, `drain`, `scale`, `apply`, `patch`, `edit`, `rollout restart` |
| `helm` | `helm` `uninstall`, `upgrade`, `rollback` |
| `terraform` | `terraform` or `tofu` `apply`, `destroy`, `import`, `taint`, `state rm` |
| `docker` | `docker` and the like with `rm`, `rmi`, `stop`, `kill`, `prune` |
| `git` | `git push --force`, `git reset --hard`, `git clean -f` |
| `chmod` | `chmod`, `chown` or `chgrp` with `-R` |
| `redirect` | `>` or `tee` to a file in `/etc`, `/var/lib`, `/boot` or `/usr` |
| `sql` | `DROP`, `TRUNCATE`, `ALTER`, and `DELETE` without `WHERE`, given to a database client |
| `firewall` | `iptables` or `nft` removing rules |
| `network` | `ip link set … down`, `ifdown` |
| `crontab` | `crontab -r` |
| `user` | `userdel`, `passwd` |
| `packages` | `apt`, `dnf`, `yum`, `zypper` or `apk` removing or upgrading packages |
| `nixos-rebuild` | `nixos-rebuild` `switch` or `boot` |
| `find` | `find` with `-delete` or `-exec rm` |
| `truncate` | `truncate`, `shred` |
| `overwrite` | `mv` or `cp` to `/etc` or `/boot` |
| `confirm` | a pattern of `production.confirm` |
| `confirm-all` | everything that is not known to only read, with `production.confirm_all` |
| `unknown` | what cannot be read: very long lines, and `!!` and the like |
| `unanswered` | the terminal did not answer the shell in time |
| `untracked` | what was typed is not known, in a shell without the integration |

The command behind `sudo`, `env`, `time`, `xargs` and the like is what counts, as are all commands of a
list or pipeline, those in `$(…)`, and the text for `sh -c`. Aliases of the first word are known.
Forms that only show what would happen, like `--dry-run`, are not risky.

```toml
[production]
confirm = ["deploy *", "*--force*"]   # patterns of whole lines that are risky, too
allow = ["rm -rf /tmp/*"]             # patterns of single commands that never are
disable = ["git", "chmod"]            # rules to switch off
confirm_all = false                   # ask about everything that does not only read
hold_without_integration = true       # see below
enabled = true
```

## How it works

The [shell integration](shell-integration.md) holds the line back and asks the terminal, which has the
rules. It works in zsh, fish, and bash 4.4 or later, also in shells on [other
hosts](remote-integration.md). Shells know from the start whether that is worth it, so elsewhere nobody
asks and Enter is as fast as ever. The patterns are not sent to other hosts.

In production, Enter takes one round trip to the terminal, and about 30 ms more in fish, which has to start
a program for it and drops what is typed in the meantime. After 0.3 seconds without an answer the shell decides: a line
with a word like `rm`, `kubectl` or `reboot` is held, and others run.

What shells are told when they start stays that way. Open a new window, or connect again, after the first
patterns were added. Everything else applies at once.

### Shells without the integration

Plain `sh`, `sudo -i`, containers and hosts that refused the integration cannot ask. There Claritty goes by
the keys: it remembers what is typed, and holds Enter itself. This is a guess.

- After completion, a line from the history or moving the cursor it does not know the line anymore. Then
  Enter always has to be pressed twice.
- It cannot tell a shell from other programs that read lines. Enter in `less`, `python` or `psql` may be held
  if the line looks risky, or if other keys were used before. Programs on the alternate screen and those
  that use the mouse are left alone.
- Other ways to run a line, and what is behind `mosh` or `tmux`, are not noticed.

`hold_without_integration = false` turns this off.

### What programs can do

Everything a shell tells the terminal can also be printed by a file. That must not turn the red off: a
host stays production until the command that connected to it ends, or the shell it was started from is
back. If it is not certain where the shell is, all hosts it may be on count.

Printed text can make the terminal show a banner. It cannot confirm or run anything. Answers are only sent
after a key was pressed, and consist of cursor keys, which run nothing in any shell.

## Known gaps

- Scripts, functions, `make deploy` and variables: `$cmd`, `rm $flags dir`.
- Aliases that are not the first word, and abbreviations of fish.
- `KUBECONFIG=other kubectl …` is judged by the context that was active before.
- Hosts are not known by name if `~/.ssh/config` gives a name to an address that does not match. Add both.
- An answer that comes after the 0.3 seconds goes to whatever reads the keyboard then. It moves the cursor
  back and forth.
