# Completing paths

While you type a path at a prompt, Claritty shows a list of what is in that directory. The shell has no part
in it: Claritty reads the directory itself and types the rest, so it is the same in bash, zsh and fish, here
and behind `ssh`.

## When it opens

A moment (100 ms) after you stop typing, if the word in front of the cursor

- has a `/` in it, or starts with `~`, `$HOME` or, as an argument, with `.`,
- or is an argument of a command that takes files, like `cat`, `vim`, `cp` or `tar`. The table is in
  [`commands.rs`](../claritty_core/src/completion/commands.rs). `cd`, `pushd` and `rmdir` only list directories,
  and for `cd` and `pushd` the list opens before there is anything of the word.

It finds the command behind `sudo`, `env A=b` and the like, and after `|`, `&&` and `;`. It stays closed for
options, while a command runs, in programs, and for what the shell put on the line, like an earlier command.

Names have to contain what you typed. Case only matters if there is an upper case letter in it. Names
that start with it are first, then those you used last: the directories of commands in the
[history](history-search.md) on that machine, and what you took from the list since Claritty started. Hidden
files are only there if you type the `.`.

An icon tells directories, files and symbolic links apart. Links on other machines have the icon of what they
lead to.

## Keys

| Key                | While the list is open                                                      |
|--------------------|-----------------------------------------------------------------------------|
| `Tab`              | Types the highlighted entry. After a directory the list goes on in there.   |
| `Down`, `Shift+Tab`| Highlight the next one. `Shift+Tab` starts over at the end.                 |
| `Up`               | Highlights the one before. On the first one it is the shell's, as always.   |
| `Enter`            | Runs what is on the line. Only after `Down`, `Up` or `Shift+Tab` it types the highlighted entry instead, and runs nothing. |
| `Escape`           | Closes the list. `Tab` belongs to the shell again until the next word.      |

All other keys go to the shell. `Tab` is the action `AcceptPath`, which can be bound to another key:

```toml
[[keyboard.bindings]]
key = "Space"
mods = "Control"
action = "AcceptPath"

[[keyboard.bindings]]
key = "Tab"
action = "ReceiveChar"
```

What is typed is what you would have typed: the rest of the name, or as many Backspaces as needed and the whole
name. It has backslashes where the shell needs them, or stays inside of the quotes you opened. A file gets a
blank behind it, and the closing quote. There is never a line break.

## Settings

```toml
[completion]
paths = true     # false turns all of this off
delay = 100      # milliseconds without typing
max_rows = 8
```

## Other machines

Behind `ssh` the entries come over the [connection for files](remote-files.md), so typing a path there may
start that connection. It needs `links.enabled`, `links.remote` and `links.remote_files`, and what that page
says about access. Without access there is no list, and typing does not try again. There is none for shells
in containers, in `kubectl exec`, and of other users (`sudo`, `su`).

## How it knows what is typed

It reads the screen from the end of the prompt (`OSC 133 ; B`) up to the cursor. So it needs the
[shell integration](shell-integration.md). In zsh the line editor also reports the line, see `k=line` there.

If something is unclear there is no list:

- the cursor is inside of a word. A gray or dim suggestion of the shell behind it does not count.
- commands over several lines, `$(…)`, backticks, parentheses, here documents
- variables other than `$HOME`, `~user`, patterns like `*.rs` and `{a,b}`
- relative paths after a `cd` on the same line, or with an option `-C`
- `host:/path`

## Limits

- Only the first 5000 entries of a directory are looked at, 2000 on other machines. The list says so.
- Names with control characters, or that are not UTF-8, are left out. So are some names inside of quotes that
  shells do not agree about: with a backslash in single quotes, with `!` or a backtick in double quotes.
- Without GNU or busybox `stat` over there, sizes and dates are missing, and links that lead nowhere always
  are.
- A key that comes before the shell showed the last ones goes to the shell, also `Tab`. That can happen on
  slow connections.
- Functions and aliases that change the directory in front of the command are not recognised.
- A listing is up to five seconds old, or from the last prompt.
