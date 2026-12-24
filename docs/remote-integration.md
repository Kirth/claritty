# Shell integration on other hosts

When you start a session with `ssh` in a shell with the integration, Claritty loads the integration on
the other side too. Commands there become blocks, the prompt and the context rows are those you have
locally, and `ssh` from there to a third host does the same again. Nothing has to be installed on the
hosts, and nothing stays there.

It works for accounts whose login shell is bash (3.2 or later) or zsh (5.0 or later). With any other
shell, or if something is missing on the host, you get the plain session you would have had. bash before
4.4 only reports prompts, directories and the `ssh` commands started from it.

## Configuration

```toml
[scopes]
# Turn it off everywhere.
remote_integration = false
# Or for some hosts: patterns with `*` and `?`, for the host as typed or its address in the
# configuration of ssh, optionally with a user in front.
remote_exclude = ["switch-*", "*.lab.example.org", "admin@10.0.0.?"]
# Try hosts that refused again in every shell, instead of after 30 days.
remote_remember_failures = false
# Do not print the message of the day.
remote_motd = false
```

Changes apply to shells started afterwards. `command ssh host` is a plain connection at any time.

The connection is also left alone if

- it is no interactive session: there is a command, `-N`, `-T`, `-W` and so on, or the input or output is
  not a terminal,
- the configuration of ssh has a `RemoteCommand` or `RequestTTY no` for the host,
- the user is `git`, as for GitHub and other forges,
- `ssh -G` fails or takes more than two seconds,
- the shell runs in tmux or screen, or has a function called `ssh` of its own.

For an interactive session, `echo $_claritty_remote_reason` (`$__claritty_remote_reason` in fish) says
afterwards why nothing was sent: `config` if `ssh -G` did not help, `excluded`, `failed-before`,
`nothing-to-send` if Claritty could not prepare the scripts, or `too-long`.

## What is sent

A single command for the other side, of about 17 KB:

```
ssh -t [options] HOST "exec sh -c 'STAGE0' sh 'BLOB' 'VARS'"
```

- `STAGE0` is a script of 520 characters in plain text
  ([`stage0.sh`](../extra/shell-integration/remote/stage0.sh)). It unpacks the blob and runs it.
- `BLOB` is a script compressed with gzip and encoded with base64
  ([`bootstrap.sh`](../extra/shell-integration/remote/bootstrap.sh)), with the scripts for bash and zsh in
  it. Claritty writes it to the file `carry` in `$CLARITTY_SHELL_INTEGRATION_DIR`. To read it:
  `tail -n +2 "$CLARITTY_SHELL_INTEGRATION_DIR/carry" | base64 -d | gzip -d`.
- `VARS` are the identifier of the session, and the settings of the prompt, the context rows and scopes.
  That includes the patterns in `remote_exclude` and `ssh_exclude`, so hosts further on can apply them.
  Nothing else of your environment is sent.

On the host, the scripts go to a directory only you can read, in `$XDG_RUNTIME_DIR`, `/tmp`, `/dev/shm` or
`/var/tmp`. The shell deletes it as soon as it has read them, before the first prompt. For the next host,
it keeps the command in memory, in a variable that is not exported. Should a session break within that
moment, the next one after a day removes what is left.

## What administrators see

The host treats this like any other `ssh host command`:

- The whole command is in audit logs that record programs with their arguments, for the login shell and
  `sh`. In the list of processes it is only there until the shell has started.
- With `ForceCommand` or a `command=` in `authorized_keys`, it is in `SSH_ORIGINAL_COMMAND`.
- sshd logs a session with a command instead of a shell, if it logs that.

## Differences to a plain session

The shell is a login shell and reads the same startup files, but:

- sshd has the login shell run the command. For that it reads its files for shells that are not
  interactive one additional time: `~/.zshenv` for zsh, and `~/.bashrc` for most builds of bash.
- There is no "Last login" line. The message of the day is printed by Claritty, from the usual files. If
  the host creates it in an unusual way, it is missing or different.
- `ps` shows bash as `-bash --posix`. It leaves that mode before the startup files run.
- When ssh ends within about two minutes, the terminal is asked how far the session got. What you type
  in that moment is lost.
- Shells started from there, like `sudo -i` or another `bash`, do not have the integration.

## Hosts that refuse

Network devices, menus and some restricted accounts do not take commands. ssh reports a login to the
terminal (`LocalCommand`), and the first thing the command does on the other side is to report as well. If
only the login was heard of and the session ended within five seconds of it, the host refused. You see
its error message, followed by

```
claritty: HOST did not accept the shell integration, connecting plainly (add it to scopes.remote_exclude to skip this)
```

and a second, plain connection. If you log in with a password you have to enter it again. Claritty
remembers the user, address and port for 30 days in `~/.local/state/claritty/remote-refused` (or below
`$XDG_STATE_HOME`) and connects plainly right away. Remove the line or the file to try again. On hosts
further on, this is remembered until that shell ends.

If a session without the integration lasts longer than those five seconds, there is no second connection,
as it was of some use. The host is still remembered if it ended within about two minutes. Dropbear refuses commands of this size, so it always gets a plain connection.

There is no second connection if the terminal cannot know that there was a login: when your
configuration has a `LocalCommand`, or `$SHELL` is a shell that may not be able to run the one from
Claritty. Exclude such a host if it refuses.
