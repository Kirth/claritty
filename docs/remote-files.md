# Files on other machines

Paths in the output of a shell behind `ssh` are links, like those on your own machine. With a second
connection in the background they are checked, have a card with facts, and open in the programs of your
desktop. When you save such a file it goes back.

## Without a connection

If the shell on the other side has the [shell integration](remote-integration.md), Claritty knows its
directory and what printed the output. That is enough to read `ls`, `find`, `grep`, `git` and
[others](helpers.md), and places like `src/main.rs:12:5`. Nobody checked that something is there, so the
underline is dotted.

The menu puts commands at the prompt over there: `cd here`, `List contents`, `Edit on host`
(`${EDITOR:-vi} +LINE PATH`) and `Insert path`. The first three also run if nothing was typed. In
production they are asked about like any other command. If the prompt is on another machine by now, or a
command is running, there is only `Copy absolute path` and `Copy as user@host:path`, and the menu says
why. In a shell of which Claritty cannot be certain where it is there are no links at all.

This is also what you get for `kubectl exec` and `docker exec` if the shell in there reports its
directory. There is no connection for those.

## The connection for files

The first time the pointer rests on a path, when you open its menu, or when you [type a path](completion.md)
over there, Claritty starts another `ssh` the
same way you got there:

```
ssh -T -o BatchMode=yes -o ConnectTimeout=8 … YOUR-OPTIONS -- jump-1 \
  "exec ssh -T -o BatchMode=yes … -l me -p 22 -- host2 'exec sh -c …'"
```

- The first hop is taken from the `ssh` process that is running in the terminal, with its options. The next
  ones use the names you typed on the way, so the configuration and keys on the jump host apply.
- It never asks for anything. If your keys are not enough, or a host key is unknown, it fails, the card says
  why (`no access: permission denied (publickey)`), and links stay as they are without a connection. A
  refused login is not tried again until you open something.
- It is used for all paths of that shell, ends 10 minutes after the last use, and when the shell ends,
  unless a file from there is open.
- The agent of ssh is only forwarded to the first host, and only if you typed `-A` or configured it. If the
  key for the last host has to come from your machine through *two* others, there is no access.
- Hosts have to be entered one after the other, or with `-J`. With `ssh jump-1 -- ssh host2` as a single
  command the shell integration is not loaded, so there are no links at all.
- It is not possible from within `sudo` or `su`, nor on systems other than Linux, as Claritty cannot look
  at the running `ssh` there.

Output can forge where a shell is. It cannot make Claritty connect anywhere else than the `ssh` that is
running, and the machine at the end must have the name its shell reported.

### What administrators see

- One more login from the same address with the same key. sshd logs a session with a command.
- The command is about 6 KB: `exec sh -c '…' sh 'BLOB'`. The blob is
  [`agent.sh`](../extra/shell-integration/remote/agent.sh), compressed. It is in audit logs that record
  arguments, and in the list of processes for as long as the connection is there.
- Then `stat`, `ls`, `readlink`, `sha256sum`, `cat`, `head` and so on, when something is looked at.
- `kubectl get`, when the pointer rests on a [resource of Kubernetes](kubectl.md#on-other-machines).
- Nothing is installed. An upload makes a file `.claritty-….new` next to the one it replaces, which is
  gone a moment later. If the connection breaks right then, it is deleted once there is another one.

It takes `sh` (dash, busybox, bash 3.2 or later, zsh), `base64` or `openssl`, and `gzip`.

## Opening and saving

`Open` in the menu, or a double click, fetches a file and opens it with the default application of your
desktop, or with `remote_open`. The copy is in `$XDG_RUNTIME_DIR/claritty/remote`, where only you can read
it. Every time you save it, it is uploaded: whether the editor renames, keeps backups, or writes in place.
A double click on a path with a line number, like `main.rs:12`, starts `$EDITOR` over there instead.

- `.desktop` files are not opened, as they could start something here. Programs only are if you pick `Open`
  in the menu, and the copy is never executable.
- `Download` puts a copy into `~/Downloads`, `Copy to the local directory` where you started `ssh`.
  Neither replaces anything.
- Permissions, owner and symbolic links stay as they are, and extended attributes and ACLs do if `cp` over
  there can copy them, which that of BusyBox cannot. A file with several names (hard links), of
  another owner, or in a directory you cannot write to can only be written into. You are asked before the first time,
  as others may see it half written.
- In [production](production.md) every upload has to be confirmed. That goes by the host the file is on,
  not by where the prompt is.

Notices are at the bottom right. They never take the keyboard, so nothing you type at the prompt is taken
for an answer. Click their buttons, or press `Ctrl+Shift+A` (`ToggleRemoteNotice`) and then the key.
Conflicts and failures are also desktop notifications, as you are probably looking at your editor.

If you close the window with something that was not uploaded, it is kept in
`~/.local/state/claritty/remote-unsaved`, with where it is from, and a notification says so. The same
happens at the next start if Claritty crashed. Files stay open when the shell they came from ends: they
belong to the window.

## Nothing is overwritten that you did not see

When a file is fetched, Claritty notes what it is: the path without symbolic links, and a hash of the
contents. A new version is written like this:

1. The file must still be the same. If it is not, nothing is written.
2. The new contents go into a file next to it, with the same permissions, and are written to disk.
3. The file is checked again, and the two are swapped in a single step (`mv --exchange`, coreutils 9.5 or
   later). Then the old one is checked, which nobody can change unseen anymore. If it is not what it
   should be, they are swapped back.
4. The result is read again.

If the file was changed, deleted, or replaced by something else, you decide: compare the versions,
overwrite, or save yours next to it as `NAME.claritty-YYYYmmdd-HHMMSS`. *Overwrite* means the version you
were shown: if it changed once more, you are asked again. If the connection breaks and it is not known
whether an upload arrived, the contents over there tell, as soon as there is a connection.

What is left:

- **Without `mv --exchange`**, which is most servers today, step 3 is a check followed by `mv`. The old file is held under
  a second name meanwhile. Somebody who *writes into* it in that moment is noticed afterwards, and their
  version is put back. Somebody who *replaces* it by a rename between the check and the rename of `mv`, a
  few milliseconds, loses their version. There is no way to prevent that in a shell.
- **When a file is written into**, because it cannot be replaced, there is the same moment between the last
  check and the write, for both kinds of changes.
- **After a swap that has to be undone**, a third version that is put there within the same milliseconds
  wins over the second.
- **Without `sha256sum`, `shasum`, `sha256`, `md5sum` or `md5`**, `cksum` and the times, size and inode
  decide together. Nobody changes `ctime` by accident. Without `stat` as well, files open but cannot be
  uploaded.
- Programs over there that have the file open do not notice. That is up to them, like with any other editor.

## Configuration

```toml
[links]
remote = true               # links in the output of other machines at all
remote_files = true         # the connection for files
remote_idle = "10m"         # when it ends without use
remote_max_size = "50MB"    # larger files are not fetched
remote_open = "default"     # or a command, like "my-editor {file}"
download_dir = "~/Downloads"
```

`remote_open` can have `{file}` (the copy), `{host}`, `{user}`, `{path}` (over there) and `{line}`. It is no
shell command, only words and quotes. It is used for all files, whatever their type.

There is no way to mount a directory. `sshfs` does that, if you need it.

## Tests

`cargo test -p alacritty claritty::remote` runs the agent with every shell there is on this machine, and
everything above that is about not overwriting. `CLARITTY_TEST_HISTORIES=300` has more random histories of
two people who save the same file. `scripts/test-remote-files.sh` goes through real `ssh` to containers.
