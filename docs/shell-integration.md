# Shell integration

Claritty knows where each command starts and ends, which directory it ran in, how it exited and
what it printed. It learns this from the shell, which sends invisible escape sequences around
every prompt and command:

| Sequence                                | Meaning                                          |
|-----------------------------------------|--------------------------------------------------|
| `OSC 7 ; file://HOST/PATH`              | Working directory, percent-encoded               |
| `OSC 7 ; kitty-shell-cwd://HOST/PATH`   | The same, not encoded                            |
| `OSC 133 ; A`                           | A prompt starts                                  |
| `OSC 133 ; B`                           | The prompt ends, the user's input starts         |
| `OSC 133 ; C ; cmdline_url=COMMAND`     | A command starts, with its percent-encoded text  |
| `OSC 133 ; D ; STATUS`                  | The command finished                             |
| `OSC 133 ; D`                           | New prompt without a command (empty line, Ctrl+C)|
| `OSC 133 ; E ; alias_url=EXPANSION`     | Follows a `C` that could not tell about an alias |
| `OSC 133 ; P ; k=r`                     | A right prompt starts                            |
| `OSC 133 ; P ; k=r ; end`               | A right prompt ends                              |
| `OSC 133 ; P ; k=s`                     | The prompt for another line of the same command  |
| `OSC 133 ; P ; k=e ; env=FACTS`         | What is active in the environment                |
| `OSC 133 ; P ; k=c`                     | The cursor is on an empty row for the context    |
| `OSC 133 ; P ; k=scope ; ...`           | A shell inside of this one, see [scopes](scopes.md) |
| `OSC 133 ; P ; k=line ; line=LINE`      | What is typed up to the cursor, for [completing paths](completion.md). Only zsh |
| `OSC 133 ; P ; k=guard ; ...`           | May this command run in [production](production.md)? |

If the first word of the command is an alias, `C` also has the option `alias_url=EXPANSION`: what
the shell replaces that word with, percent-encoded. With `alias ll='ls -l'` the command `ll src` is
reported as `cmdline_url=ll%20src;alias_url=ls%20-l`. An expansion that starts with an alias itself
is expanded further. This is how Claritty knows that the output of `ll` is that of `ls`, see
[helpers](helpers.md).

`A` and `B` are part of the prompt, so a shell that redraws its prompt sends them again. The marks
around a right prompt (`RPROMPT` in zsh, `fish_right_prompt` in fish) are part of that. They tell it
from something you typed: Claritty only runs commands for you, like `cd` for a directory you
clicked, while the command line is empty.

### Environment

`FACTS` are pairs of `key=value` joined with `&`, with percent-encoded values:

```
OSC 133 ; P ; k=e ; env=branch=feat%2Fx&nix=impure&kube=eu-prod&kube_ns=web ST
```

They are sent before every prompt, after `OSC 7`, and replace all earlier ones: what is missing is
not active. Unknown keys are ignored. All of it is at most 1024 bytes long, and a value at most 256.
Control characters are removed.

| Key          | Value                                                                     |
|--------------|---------------------------------------------------------------------------|
| `branch`     | git branch of the directory, or 7 characters of a detached `HEAD`         |
| `nix`        | `IN_NIX_SHELL`                                                            |
| `nix_name`   | `name`, inside of a Nix shell                                             |
| `direnv`     | `DIRENV_DIR` without the `-` in front                                     |
| `kube`       | Current context of the files in `KUBECONFIG`, or of `~/.kube/config`      |
| `kube_ns`    | Namespace of that context, if it has one                                  |
| `kubeconfig` | `KUBECONFIG` if it is set, `1` if it is longer than 256 characters        |
| `aws`        | `AWS_PROFILE`                                                             |
| `aws_vault`  | `AWS_VAULT`                                                               |
| `os_cloud`   | `OS_CLOUD`                                                                |
| `gcp`        | `GOOGLE_CLOUD_PROJECT`, or `CLOUDSDK_ACTIVE_CONFIG_NAME`                  |
| `azure`      | `AZURE_SUBSCRIPTION_NAME`, or `AZURE_SUBSCRIPTION`                        |
| `venv`       | Last component of `VIRTUAL_ENV`                                           |
| `conda`      | Last component of `CONDA_DEFAULT_ENV`, unless it is `base`                |
| `home`       | `HOME`, so that Claritty knows whether `~` means the same to the shell    |

Nothing else from the environment is sent. The scripts start no program to find these out: they read
`.git/HEAD` and the Kubernetes configuration (up to 8 files of 256 KiB) themselves.

### Context rows

If the directory, the host or one of the facts (but for `kubeconfig`) differs from the last prompt,
the scripts put `OSC 133 ; P ; k=c` and a line feed in front of the prompt, before the `A`. That
leaves an empty row, on which Claritty shows what it knows about the block below: directory, branch,
host if it is another one, and what is active in the environment. Kubernetes contexts that match
`warn_contexts` in the `[status_bar]` section are yellow. The [status bar](status-bar.md) shows the
same for the current prompt. The first prompt has such a row, and
so have the first one after `clear`, `reset` or Ctrl+L and the first one after leaving a
[shell inside of this one](scopes.md). The rest of the prompts do not.

It is a normal empty line for everything else: it is copied as one, and programs may write over it, in
which case nothing is shown there.

The scripts only do this if `CLARITTY_CONTEXT_ROWS` is `1`, which Claritty sets unless
`context_rows = false` or `enabled = false` in the `[blocks]` section of the configuration.

## The prompt

Claritty replaces the prompt with a single symbol, which is red after a command failed:

```toml
[prompt]
managed = true
symbol = "❯"
symbol_root = "#"
```

With `managed = false` your own prompt stays. This applies to shells started afterwards. To decide
that for a single shell, set `CLARITTY_PROMPT=0` in it or in its startup file; the next prompt is
yours again. In Claritty's environment it applies to all shells.

The scripts set the prompt last, after your startup files and hooks. That works with starship,
oh-my-posh, powerlevel10k (including its instant and transient prompt) and pure as well: they run, but
what they come up with is not shown. Right prompts, indicators of the vi mode and prefixes like
`(venv)` are not shown either. If you do not want your prompt back, removing the program that makes it
from your startup files makes the shell faster.

## Automatic loading

Claritty loads the integration into the bash, zsh or fish it starts. Your startup files are not
changed and run as they always do. Other shells, commands given with `-e`, and shells started
with arguments that skip the startup files (`zsh -f`, `fish --no-config`) or run something other
than an interactive session (`bash -c`) are left alone.

It is also loaded into the shells you start from that one with `bash`, `zsh`, `fish`, `nix-shell`,
`nix develop` and `nix shell`, and on [other hosts](remote-integration.md). In [containers](containers.md) the
prompt does the same. For shells of other users load the script yourself as described below. [Scopes](scopes.md) has the details.

## Turning it off

In the configuration file, for everything or for a single shell:

```toml
[shell_integration]
enabled = false
# bash = false
# zsh = false
# fish = false
```

Or with the environment variable `CLARITTY_SHELL_INTEGRATION=0`. In Claritty's environment it
turns off automatic loading; in a shell's environment it also stops scripts sourced by hand.

fish 4 sends most of the sequences by itself. To stop that too, run
`set -Ua fish_features no-mark-prompt` once.

## Remote hosts, tmux and nested shells

For sessions started with `ssh`, Claritty loads the integration on the other side by itself, see
[Shell integration on other hosts](remote-integration.md). What follows is for everything else.

The scripts work on their own. Copy the one for the remote shell:

```sh
scp "$CLARITTY_SHELL_INTEGRATION_DIR/claritty.bash" host:.claritty.bash
```

and source it at the end of the shell's startup file:

```sh
# ~/.bashrc
[[ -r ~/.claritty.bash ]] && source ~/.claritty.bash

# ~/.zshrc
[[ -r ~/.claritty.zsh ]] && source ~/.claritty.zsh

# ~/.config/fish/config.fish
test -r ~/.claritty.fish; and source ~/.claritty.fish
```

Claritty then knows which commands ran on that host, and through which others you got there, see
[scopes](scopes.md).

The remote prompt is left alone, and there are no context rows, since the variables that ask for them
are not there. To have both, let ssh pass them on: `SendEnv CLARITTY_PROMPT* CLARITTY_CONTEXT_ROWS`
in `~/.ssh/config`, and `AcceptEnv` with the same names in the configuration of the server. Or set
`CLARITTY_PROMPT=managed` and `CLARITTY_CONTEXT_ROWS=1` in the startup file on that host.

Loading a script twice is harmless. The scripts are also in `extra/shell-integration` in the
source tree. tmux and other multiplexers interpret these sequences themselves and may not pass
them on to Claritty. For that reason the scripts leave the prompt alone and print no context rows
if `TERM` starts with `tmux` or `screen`.

## Environment variables

- `CLARITTY_SHELL_INTEGRATION`: set it to `0` to disable the integration. Claritty never sets it.
- `CLARITTY_SHELL_INTEGRATION_DIR`: set by Claritty for the shells it loads the integration into,
  the directory holding the scripts. It lives in `$XDG_RUNTIME_DIR/claritty`, or in
  `~/.cache/claritty` when there is no runtime directory.
- `CLARITTY_PROMPT`: `managed` if the prompt is to be replaced, checked at every prompt. Set it to `0`
  to keep yours.
- `CLARITTY_PROMPT_SYMBOL`, `CLARITTY_PROMPT_SYMBOL_ROOT`: the prompt.
- `CLARITTY_PROMPT_ACCENT`, `CLARITTY_PROMPT_ERROR`: its colors, as parameters of the escape sequence
  `CSI ... m`. The first is the accent color of the overlay.
- `CLARITTY_CONTEXT_ROWS`: `1` if there are to be context rows.
- `CLARITTY_SCOPES`: `0` if shells inside of this one are not to be announced. The commands to do it for are
  in `CLARITTY_SCOPES_WRAP`, out of `ssh nix kubectl docker sudo shell`. Both are read at the first
  prompt. `CLARITTY_SCOPES_KEEPALIVE`, `CLARITTY_SCOPES_SSH_EXCLUDE`, `CLARITTY_SCOPES_REMOTE`,
  `CLARITTY_SCOPES_REMOTE_EXCLUDE`, `CLARITTY_SCOPES_CONTAINERS` and `CLARITTY_SCOPES_CONTAINER_EXCLUDE` are the other options of the `[scopes]` section.
- `CLARITTY_PRODUCTION`: when to ask before a command runs, `0` never, `1` always, `2` for commands about other
  places, `3` until an answer told. `CLARITTY_PRODUCTION_HOSTS` and `CLARITTY_PRODUCTION_CONTEXTS` are the
  patterns of the `[production]` section.
- `CLARITTY_SCOPE`: set by the scripts, the identifier and process of the innermost shell that has them.
- `CLARITTY_SI_*`: private, removed while the shell starts.

## Limitations

- bash before 4.4 (macOS ships 3.2) only reports prompts and the working directory.
- bash reports the command as it is in its history: compound commands typed on several lines are
  joined. Lines that do not enter the history (`HISTCONTROL`, `HISTIGNORE`) are reported without
  their text; with `ignoredups` or `ignoreboth` that includes repeated commands.
- bash without `promptvars` (`shopt -u promptvars`) does not report commands.
- Aliases are only reported for names made of letters, digits and `_.+:%,-`, and up to 1024
  characters. Functions are not aliases: for a function `ll` nothing is reported. fish makes its
  aliases into functions but remembers what they are, so those work, and so do the `ls`, `ll` and
  `la` it comes with.
- zsh themes that rebuild `PS1` in their own hook and replace the `zle-line-init` widget without
  calling the previous one (oh-my-posh) hide the end of the very first prompt.
- In fish, context rows above your own prompt are left out with vi key bindings, as the mode would be
  shown on them.
- The Kubernetes configuration is read the way `kubectl` writes it. Other YAML, like `{...}` on a
  single line, is not understood.
- The integration is not loaded when `$SHELL` is unset and no shell is configured, nor into the
  default login bash on macOS.
