# Searching the command history

The history palette (`Ctrl+Shift+R`) and `alacritty history` take the same queries. In the palette,
`F1` (or `?` in the empty text field) shows a cheat sheet with all filters and keys.

## Syntax

A query is a list of words and `key:value` filters separated by spaces. The order does not matter
and everything has to hold.

| query | finds commands |
| --- | --- |
| `cargo test` | with both words |
| `"cargo test"` | with exactly this text; quotes also make `*`, `?`, `:` and a leading `-`, `!` or `^` ordinary characters |
| `-word`, `!word`, `-"a phrase"` | without it |
| `^git`, `push$` | that start or end with it |
| `git*push`, `v?.txt` | with any text for `*` and one character for `?`, anywhere in the command |
| `exit:fail`, `exit:ok`, `exit:101`, `exit:1,2`, `exit:>0` | by exit status |
| `dir:.`, `dir:~/Computer`, `dir:/srv`, `dir:foo*/`, `dir:*` | by directory, see below |
| `host:angar`, `host:.`, `host:controller-*` | by host; `.` is this machine, and the domain may be left out |
| `branch:main`, `branch:.`, `branch:feat/*` | by git branch; `.` is the current one |
| `in:ssh`, `in:nix,kube`, `-in:sudo` | that ran in a shell of this kind, or in one within it: `ssh`, `nix`, `kube`, `docker`, `sudo`, `su` or `shell`, see [scopes](scopes.md) |
| `is:prod`, `-is:prod` | in [production](production.md), or not; also `is:confirmed`, `is:unguarded`, and `is:uncertain` if the scope may be another one |
| `via:jump-1`, `via:10.0.*` | on a host that was reached through this one |
| `as:root`, `as:deploy,post*` | as this user |
| `time:1h`, `time:today`, `time:7d`, `time:2026-12-24`, `time:2026-12-01..2026-12-24` | that started within this time: since an age or the last midnight, on a day, or from one day to another, both included; days are those of local time |
| `since:2d`, `since:yesterday`, `since:2026-12-01`, `before:2026-12-01T09:30` | by start time; units are `m h d w`, dates are local time |
| `took:>30s`, `took:<1s`, `took:>=2m` | by duration; units are `ms s m h` |
| `out:panicked`, `out:"no such file"`, `out:err*42` | by recorded output; wildcards stay within a line |

- **Alternatives.** Commas and repeated keys mean "or": `exit:1,2` is `exit:1 exit:2`. Different
  keys all have to match. For a range of durations negate one end: `took:>10s -took:>1m`.
- **Negation.** `-` or `!` works in front of filters too: `-host:web-*`. Of several negated values
  none may match. Commands for which the property is unknown are kept. Words that start with `--`,
  like `--release`, are ordinary words; a short option needs quotes, `"-p"`.
- **Case** matters only for words and values that contain a capital letter.
- **Mistakes.** A filter with an invalid value is ignored and explained, it never empties the list.
  Text with a colon that is not a known key, like `http://localhost:8000`, is an ordinary word.
- In a word, a quote is only special at its start, because commands are full of quotes. In the value
  of a filter it works anywhere. Within quotes, `\"` and `\\` are a quote and a backslash.

### Scopes

Commands know the [scopes](scopes.md) they ran in: the shells started from other shells, like
`nix-shell`, `ssh` or `sudo -i`.

- `in:` looks at all of them. After `nix-shell`, `ssh jump-1` and `ssh worker-1`, commands are found
  with `in:nix` as well as with `in:ssh`.
- `host:` is the host the command ran on, here `worker-1`. `via:` are the hosts in front of it: the
  ones ssh was used on, here `jump-1`, and jump hosts from the configuration of ssh. Their address
  works as well as their name, with or without the domain.
- `as:` is the user of the innermost shell that has one of its own, as far as that is known. It is
  not known for commands of the first shell, so nothing finds those.

Commands recorded before there were scopes count as those of the first shell. The list shows the
scopes next to the branch, and the preview shows all of them.

### Directories

Patterns that start with `/`, `~`, `./` or `../`, as well as `.` and `..`, refer to one place and
include everything below it. All others are compared with the names of directories, wherever they
are. `*` and `?` stay within a name, `**` does not.

| filter | `~/demo/foo1` | `~/demo/foo1/src` | `~/demo/foobar/src` | `/srv/xfoo` |
| --- | --- | --- | --- | --- |
| `dir:foo*` | yes | | | |
| `dir:foo*/` | yes | yes | yes | |
| `dir:foo1/src` | | yes | | |
| `dir:foo*/src` | | yes | yes | |
| `dir:~/demo/foo1` | yes | yes | | |
| `dir:~/**/src` | | yes | yes | |
| `dir:*foo` | | | | yes |
| `dir:*` | yes | yes | yes | yes |

With `=` in front it is only the directory itself: `dir:=.`, `dir:=~/demo`.

`dir:.` is the current directory of the terminal and everything below. The palette uses it as long
as there is no `dir:` in the text.

## In the palette

The text is all there is to a search. The buttons below it show its filters. Each has a menu, which
opens with a click or with `Ctrl+F`, and what is chosen there is written into the text:

- `dir`: here (`dir:=.`), here and below (no filter in the text), any (`dir:*`)
- `exit`: ok, failed, any
- `host`: this one (`host:.`), others in the history, any
- `branch`: the current one (`branch:.`), others on which commands ran in this directory or below, any
- `time`: last hour (`time:1h`), today, last 7 days, last 30 days, any

In a menu `Left` and `Right` go to the other filters, `Up` and `Down` select, `Enter` applies and
`Escape` closes it. Typing closes it as well. `Alt+D`, `E`, `H`, `B` and `T` go through the most
common values of a filter without a menu. A filter that is none of these is shown as typed.

The menus have the eight hosts and branches used last. For branches, the newest 5,000 commands of
the directory and up to 20,000 of those below it are looked at.

With `out:` the preview starts at the first match.

## On the command line

    alacritty history 'dir:* "cargo test" !clippy took:>30s'
    alacritty history --failed 'since:yesterday out:panicked'
    alacritty history -- -cargo exit:fail
    alacritty history --explain 'dir:foo*/ exit:1,2'

The query needs quotes for the shell, and `--` in front if it starts with `-`. Without a `dir:`
filter or `--here` all directories are searched. Options are combined with the query; one about the
same property as a filter in the query is ignored, with a note. With `--json`, `scopes` is a list
with the `kind` and `label` of every scope, and what is known of `user`, `host`, `address`, `via`,
`context` and `namespace`. `--explain` prints how the query is
understood. Problems and notes go to standard error.

## The index over the output

`out:` uses an index (SQLite FTS5, trigrams) in the history database. It holds nothing that the
recorded output does not, which has its secrets redacted, and what is deleted from the history is
removed from it as well.

- **Size.** On a generated history of 200,000 commands the database grew from 411 MB to 507 MB.
- **Existing histories** are indexed by the first terminal that is started after the update, in
  small steps, newest commands first. That took 43 seconds for the history above. It continues where
  it stopped if the terminal is closed. Until it is done `out:` finds what is indexed so far, and the
  palette shows the progress.
- **Older versions** of Claritty cannot open the database after the update. The same goes for the
  ones that added scopes and that store them once. The latter rewrites the commands that have scopes.
- **Short text.** The index needs three characters in a row that are not wildcards. Otherwise, as
  well as without the index, `out:` only searches the newest 2000 commands that match the rest of the
  query, and says so.
- **Turning it off.** `index_output = false` in the `[history]` section removes the index. Turning it
  on again creates it anew.
