# Status bar

Claritty shows where the shell is and what it is doing in a bar at the edge of
the window. It needs the [shell integration](shell-integration.md); without it
only the recording indicator and the clock have something to say.

The options are documented in the `STATUS BAR` section of
[alacritty(5)](../extra/man/alacritty.5.scd).

## What it shows

| Part | Shows | Where it comes from | When it is read |
| --- | --- | --- | --- |
| host | `user@host` if the shell is not on this machine, colored by `host_rules` | host reported by the shell, or the arguments of `ssh`, `mosh`, `telnet` | when the shell reports a directory, when a command starts or ends |
| directory | path, with `~` | reported by the shell | same |
| git | branch or commit, `↑` ahead, `↓` behind, changed files | the branch as the shell reports it, then `.git/HEAD` and `git status`, on a thread | directory changes, a command finished, the shell reports another branch, the window got the focus |
| environment | Nix shell or direnv, Kubernetes context and namespace, profiles for AWS, OpenStack, Google Cloud and Azure, Python environment | reported by the shell | at every prompt |
| state | exit status and duration, or the running command | command blocks, and the history for the usual time | every second while a command runs |
| recording | whether commands are recorded | the writer of the history | when that changes |
| clock | time of day | | every minute, if `clock = true` |

The environment is the same as on [context rows](shell-integration.md#context-rows).
Kubernetes contexts that match one of `warn_contexts` are yellow in both places.
`kube_contexts` in the [`[production]`](production.md) section supersedes that option: it also asks before
risky commands. A list other than the default counts there as well.
The defaults are broad, `*live*` is also in `delivery`; to choose others:

```toml
[status_bar]
warn_contexts = ["*-prod", "customer-?"]
```

While a command like `ssh` runs, neither branch nor environment show, since those of
the local shell do not matter there. If the shell on the other side has the
integration, the bar shows what that one reports, see [scopes](scopes.md). Its commits ahead and behind and
its changed files are not known.

Clicks:

- A directory: `cd` to it. It runs right away if nothing was typed at the prompt
  and `links.execute` is on, otherwise it is only put there. Nothing happens
  while a command is running, and for directories of other hosts.
- A directory, right button: the menu that links to directories have.
- Exit status: scroll to the command.
- `notify when done`: tell when the running command is done, also if the window
  is focused.
- `recording`: open the history palette.

`ToggleStatusBar` and `NotifyWhenDone` are actions for key bindings. Neither has a
default:

```toml
[keyboard]
bindings = [
  { key = "N", mods = "Control|Shift", action = "NotifyWhenDone" },
  { key = "F9", action = "ToggleStatusBar" },
]
```

The bar has no background of its own: an image set with `window.background_image` shows behind it. In
[production](production.md) it is red and opaque.

## Not enough room

These are left out one after the other until the rest fits: clock, recording,
notify button, changed files, ahead and behind, directories in the middle of the
path from the left, usual time, lines of output, badges, git, all directories but
the last, duration, directory, host. Long names and the running command are
shortened if there is no room for all of their text.

## The row it takes

The bar is not drawn over the terminal: programs get a terminal that is a row
smaller, also those that use the whole screen, and clicks on the bar never reach
them. Around it is as much of the window padding as looks good, so without padding
the bar is exactly one row high. `window.dimensions` does not include it. There is
no bar if the window is less than three rows high.

With `position = "Bottom"` the order is, from top to bottom: terminal, search,
messages, status bar. With `position = "Top"` the bar is above the terminal and
everything else stays where it is. The pinned header of a command block belongs to
the terminal, so it is below the bar.

## What it costs

- An idle terminal draws nothing. While a command runs there is one frame per
  second, together with the timer of the command block, in which only the timer
  changes.
- `git status` runs on a thread, without taking locks. It has 300 ms and is killed
  with everything it started if it needs longer. After that it is not tried again in
  this repository for 5 seconds, then 10, up to 10 minutes. There is never more
  than one per repository, whatever the number of windows. Until it is done the old
  numbers show, dimmed after 100 ms or if it failed. The branch is read from
  `.git` and is not affected by any of this.
- The usual time is the median of the latest successful runs, at most 25, with the
  same command line in the same directory. It is looked up once per command, on the
  same thread, when it has been running for a second.

## Notifications

Commands that took `notify_after` seconds or more cause a desktop notification if
the window is not focused when they finish. The window asks for attention as well.
Notifications have the command line, with the same things replaced as in the
history, its exit status and its duration, but never its output. They are sent by
running `notify-send` (`osascript` on macOS); if there is none, that is logged and
only the window asks for attention.
