# Shell integration

Claritty knows where each command starts and ends, which directory it ran in, how it exited and
what it printed. It learns this from the shell, which sends invisible escape sequences around
every prompt and command:

| Sequence                                | Meaning                                          |
|-----------------------------------------|--------------------------------------------------|
| `OSC 7 ; file://HOST/PATH`              | Working directory, percent-encoded               |
| `OSC 133 ; A`                           | A prompt starts                                  |
| `OSC 133 ; B`                           | The prompt ends, the user's input starts         |
| `OSC 133 ; C ; cmdline_url=COMMAND`     | A command starts, with its percent-encoded text  |
| `OSC 133 ; D ; STATUS`                  | The command finished                             |
| `OSC 133 ; D`                           | New prompt without a command (empty line, Ctrl+C)|

`A` and `B` are part of the prompt, so a shell that redraws its prompt sends them again.

## Automatic loading

Claritty loads the integration into the bash, zsh or fish it starts. Your startup files are not
changed and run as they always do. Other shells, commands given with `-e`, and shells started
with arguments that skip the startup files (`zsh -f`, `fish --no-config`) or run something other
than an interactive session (`bash -c`) are left alone.

Shells you start inside that shell are not integrated, unless you load the script yourself as
described below.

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

Loading a script twice is harmless. The scripts are also in `extra/shell-integration` in the
source tree. tmux and other multiplexers interpret these sequences themselves and may not pass
them on to Claritty.

## Environment variables

- `CLARITTY_SHELL_INTEGRATION`: set it to `0` to disable the integration. Claritty never sets it.
- `CLARITTY_SHELL_INTEGRATION_DIR`: set by Claritty for the shells it loads the integration into,
  the directory holding the scripts. It lives in `$XDG_RUNTIME_DIR/claritty`, or in
  `~/.cache/claritty` when there is no runtime directory.
- `CLARITTY_SI_*`: private, removed while the shell starts.

## Limitations

- bash before 4.4 (macOS ships 3.2) only reports prompts and the working directory.
- bash reports the command as it is in its history: compound commands typed on several lines are
  joined. Lines that do not enter the history (`HISTCONTROL`, `HISTIGNORE`) are reported without
  their text; with `ignoredups` or `ignoreboth` that includes repeated commands.
- zsh themes that rebuild `PS1` before every prompt hide the end of the very first prompt.
- The integration is not loaded when `$SHELL` is unset and no shell is configured, nor into the
  default login bash on macOS.
