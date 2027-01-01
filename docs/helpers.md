# Command helpers

Paths in the output of commands are links: they are underlined below the pointer, a card shows
details once it rests there, and the right mouse button opens a menu. Helpers are what finds those
paths. A helper knows how to read what one command prints. All other output is read by the default
helper, which looks for anything that could be a path.

    $ ls src docs
    docs:
    'a b.txt'   notes.txt      <- docs/a b.txt, docs/notes.txt

    src:
    main.rs                    <- src/main.rs

The code is in `alacritty/src/claritty/overlay/links/`.

## The three layers

| Layer | Files | What it does |
|-------|-------|--------------|
| Helpers | `helpers.rs`, `helpers/` | Text goes in, items come out: "these characters stand for this path". Pure functions without I/O or UI. |
| Entities | `entity.rs`, `resolve.rs`, `root.rs`, `details.rs`, `command.rs` | What an item stands for: where its path starts, whether it exists, its metadata, what can be done with it, and all safety rules. The file system is only used on worker threads. |
| Presentation | `links.rs`, `menu.rs`, `card.rs` | Underline, menu and hover card, the same for every helper. |

`reader.rs` connects the first layer to the terminal. For the line below the pointer it finds the
block, parses its command (with the alias the shell reported, see
[shell integration](shell-integration.md)), and picks the first helper that matches. The default
helper is used for text outside of blocks, on the alternate screen and in prompts, for commands no
helper matches, and for everything if `links.helpers` is `false`.

## Mouse buttons

| On a link | `menu_button = "Right"` (default) | `menu_button = "Left"` |
|-----------|-----------------------------------|------------------------|
| Right click | opens the menu, a selection stays | extends the selection |
| Double click | does what is first in the menu | selects the word |
| Click | clears the selection | opens the menu |
| *Control* and click | does what is first in the menu | the same |
| Triple click | selects the line | the same |

For a directory that is `cd`, which runs right away at an empty prompt (`links.execute`). Commands
for files are only put at the prompt.

If what is first in the menu needs a prompt and there is none, the menu opens instead. On text that
is no link the terminal handles every click. If a double or right click comes before the file system
answered whether something is a link, the click is held back for up to 150 ms, then the terminal gets
it. This only happens right after the pointer moved there, and never blocks anything else. While text is
being selected there are no links, until the pointer moves after the button was released. An
application that captures the mouse gets all of these clicks unless *Shift* is held.

## Adding a helper

Create `helpers/<command>.rs` with a type that implements `Helper`, and add it to `HELPERS` in
`helpers.rs`:

```rust
pub struct GitStatus;

impl Helper for GitStatus {
    fn matches(&self, command: &ParsedCommand) -> bool {
        command.name() == "git" && command.arguments.first().is_some_and(|word| word.text == "status")
    }

    fn parse(&self, context: &BlockContext<'_>, rows: &RowsView<'_>) -> Vec<Item> {
        // One line, `rows.line`, at a time.
    }
}
```

`matches` gets a single command after quotes were removed and wrappers like `sudo`, `env`, `sccache` or
`nix develop -c` were skipped. Words that contain something only the shell knows, like `*.rs` or `$DIR`,
are marked `opaque`. **Refuse options you do not know.** The default helper is better than a wrong
reading. `options.rs` takes options apart. Lists of commands and redirected output never get there,
with two exceptions:

- `cd <directory> && <command>` or with `;`, if the directory is written out. The paths start there.
- A pipeline of filters that only drop or reorder whole lines: `cat`, `tee`, `head`, `tail`, `less` with
  options like `-FRX`, `sort`, `uniq`, and `grep` with one pattern and no options that add or cut
  anything. `command.pipe` tells what can be missing: nothing above a line (`Kept::Start`), the start
  (`Kept::End`), or any line (`Kept::Some`). A helper that needs the lines above has to refuse the last
  one. Remember that many programs print something else if they do not write to a terminal.

`parse` returns the items on one line. Each has the range of characters that becomes the link and an
`Entity`. Relative paths start at its `Anchor`: the directory the command ran in, or the closest one
above some directory that is the top of a git repository, a cargo workspace or a cargo package. Helpers
only name it. It is looked for on a worker thread, without starting any program. `Expect` says what has to be there
for the item to become a link: `Existing` follows symbolic links, `Listed` also accepts broken ones,
`ListedFile` rejects directories. If the same text can mean two things, return both items, the better
one first.

If the meaning of a line depends on what is above it, `rows.paragraph()` returns the first 8 lines of
the paragraph (lines without a blank one in between). It is `None` if the paragraph starts more than
4096 rows above, or if that was dropped from the scrollback. Return nothing in that case.
`rows.walk_up()` visits up to 2048 rows of lines above one by one. Look at `cell` before asking for
`text`, and end at the line that settles it: items are kept until that one changes.

An item can have a `status`, a word like `modified` that is shown in the card. Lines that come from
another program, like what `cargo run` starts, can be left to the default helper with `is_foreign`.

### What it costs

Output is parsed when the pointer is on it, one line at a time, while the terminal is locked. How much
was printed makes no difference. The items of the last line are kept until its text, the first line of
its paragraph, or the number of columns changes. `parse` should take some microseconds, up to about a
hundred if it has to go up as far as it can, and must not keep anything between calls. To measure it:

    cargo test --release -p alacritty measure_large_output -- --ignored --nocapture

### Tests

Test the parser with output the command really printed, not with what it is expected to print:
`helpers/<command>/fixtures.txt` has the output of many commands, captured from a terminal of 80
columns, and `helpers/<command>/tests.rs` checks that every layout leads to the same files.
`helpers/testing.rs` reads them. Also test lines that must not have items, such as error messages.
`scripts/claritty-shots/scenarios/helpers-*.sh` try it with a real shell and pointer.

## Safety rules

Anyone can write to a terminal: a file downloaded from somewhere, a log, a program on another machine.
A helper must not make its output more trusted than any other. These rules are enforced below the
helpers, and have to stay that way:

1. **Nothing is offered until it was found to exist.** A helper only makes proposals. On other machines
   that takes a [connection for files](remote-files.md). Without one the underline is dotted, the menu
   says `not verified`, and there are only commands for the shell over there.
2. **Nothing from the output is executed.** Actions put text at the prompt, where it can be read
   before pressing Return, with paths in single quotes. For files there are exactly two commands that also run,
   `cd '<path>'` and `ls -l '<path>'`, for a directory that was found to exist. At a prompt on another
   machine these also run without that, and so does `${EDITOR:-vi} '<path>'`. The
   path is relative if it is in the working directory of the prompt; `cd` may also get `..` or
   `~/'<path>'`. They do so only if the shell integration says that nothing was typed at the prompt: a click never runs
   what the user typed. `links.execute = false` turns this off. One more action hands a file to the
   desktop's default application. For executables and launchers that is never what a double click or
   a click with *Control* does, it has to be picked from the menu. For a [resource of
   Kubernetes](kubectl.md) only commands that read run: `describe`, `logs` and `get`. Its name has to be valid in
   Kubernetes, but nobody checked that it exists.
3. **Paths that could mislead are dropped**, like those with control characters or characters that
   change the direction of text.
4. **Output of other machines has no local paths.** That is output of blocks from another host, and of
   commands like `ssh` or `docker exec`, also behind an alias. Paths in blocks from another host belong
   to that host: commands only go to a prompt that is there as well, and files are looked at through a
   connection that has to end at a machine of that name.

## All helpers

| Commands | Relative paths start at |
|----------|-------------------------|
| [`ls`](#ls) | what was listed |
| [`git`](#git) `status`, `diff`, `show`, `log`, `stash show`, `ls-files`, `grep` | the working directory or the top of the repository |
| [`grep`, `rg`, `ag`, `ack`](#grep-rg-ag-and-ack) | the working directory |
| [`cargo`, `rustc`](#cargo-and-rustc) | the top of the workspace |
| [`find`, `fd`, `tree`](#find-fd-and-tree) | the working directory |
| [`kubectl`, `oc`](kubectl.md) `get`, `describe` | no paths, but resources of the cluster |

For all of them settings in configuration files and in the environment of the shell are not known.

## `ls`

Written for GNU ls, which quotes unusual names on a terminal so that its output is unambiguous.
It understands:

- columns (default, `-C`, `-x`), one name per line (`-1`) and the long format (`-l`, `-g`, `-o`, `-G`,
  `-n`, `--author`), including targets of symbolic links,
- `-i` and `-s` in all of them, `-h` and other units, `-F`, `-p`, `--file-type`,
- `-a`, `-A`, `-d`, `-R`, and several arguments with a header for each directory,
- the quoting styles `shell`, `literal` (`-N`), `escape` (`-b`) and `c` (`-Q`),
- dates of most locales and every numeric `--time-style`.

Left to the default helper, which looks for names in the directory where the command ran:

- `-m`, `-Z`, `--zero`, `--dired`, `--quoting-style=locale`, `-f` with `-l`, abbreviated long options,
  time styles with directives like `%c` whose number of words is not known,
- columns in pipelines (`ls | head`), where names are not in columns. `ls -1 | head` and `ls -l | head`
  are understood,
- shell functions around `ls`, since only aliases are reported by the shell,
- other programs, like `eza`, `exa` and `lsd`: their icons, trees and quoting are different.

Other limits:

- With variables, globs or command substitutions as only argument it is not known what was listed. Names
  are looked for in the working directory, and those that are not there are no links.
- `ls` of other systems does not quote names. There, names that contain two blanks in a row are not
  found in columns, and neither are names in columns that are only one blank apart.
- Settings in the environment of the shell (`QUOTING_STYLE`, `TIME_STYLE`) are not known, only those in
  front of the command.

## `git`

- `git status`, long and short (`-s`, `--porcelain`), with the state of the file in the card. Paths start
  at the working directory, or at the top of the repository with `--porcelain`.
- `git diff`, `show`, `log` and `stash show`, whose paths start at the top of the repository unless
  `--relative` is given: the headers of patches, `--stat`, `--numstat`, `--name-only` and
  `--name-status`. The `@@` line of a hunk is a link to the first line of the hunk in the new file.
- `git ls-files`, also with `--full-name`, and `git grep`, see below.
- `git -C <directory>`, names in quotes (`core.quotePath`), and renames (`a -> b`, `{a => b}/c`).

No links are paths in statistics whose start was replaced by `...`, hunks if anything between them and
the `diff` line is missing (after a jump in `less`, or more than 2048 rows), and combined diffs of merges
apart from the name of the file. In a patch with statistics only the patch has links. The text of files
in patches and the messages of commits are read by the default helper.

Left to the default helper: `--git-dir`, `--work-tree` and `GIT_*` variables, `-z`, `--porcelain=v2`,
`--graph`, `--word-diff`, `-R`, `--no-index`, `--src-prefix` and the like, formats made of placeholders,
`git show <commit>:<file>`, aliases of git, and all other commands. Headings of `git status` are only
known in English. In other languages only untracked files are links.

## `grep`, `rg`, `ag` and `ack`

- `path:line:column:text`, with `-` instead of `:` for lines around a match,
- a heading with the path and lines like `12:text` below, where the numbers are links to that line,
- only `12:text` if a single file was searched, then the numbers are links as well,
- `-c`, `-l`, `--vimgrep` and `rg --files`.

Notices about binary files are no links. `path-12-text` can be ambiguous, the longest path that exists
is used. Without line numbers, lines around a match are no links, since a path can contain a dash.

Left to the default helper: `-z`, `-b`, `-T`, `--json`, `--stats`, other separators, headings without line
numbers (`rg -N`) or behind a filter that drops any line, and `grep` reading its input.

## `cargo` and `rustc`

- places in diagnostics (`--> src/lib.rs:2:9`, `::: ...`), also with `--message-format short`,
- `thread '...' panicked at src/lib.rs:2:9:`,
- the directory behind `Compiling`, `Checking` and `Documenting`,
- sources and binaries behind `Running` and `Executable`, and the documentation behind `Generated`.

The compiler runs at the top of the workspace, so this is where paths start. Problems in manifests start
at the working directory. Sources of tests start at their package, and are no links if the options do not
say which one that is (`-p`, `--workspace`). With `run`, `test` and `bench` all other lines are read by the
default helper. `build`, `check`, `clippy`, `doc`, `rustc`, `rustdoc` and `fix` are known as well, and
every other command of cargo is left to the default helper.

## `find`, `fd` and `tree`

- `find` and `fd`: a path per line, starting with one of the directories that were asked for. `fd -l` is
  read like `ls -ld`.
- `tree`, also with `-a`, `-d`, `-f`, `-F` and `-L`: the path is put together from the lines above. If
  these are not all there, or more than 2048 rows away, there is no link.

Left to the default helper: `-ls`, `-printf`, `-print0`, `-exec` and the like of `find`, `-x`, `-0` and
`--format` of `fd`, and options of `tree` that print more than names. Names that contain a line break are no
links, and neither are names with a backslash in `tree`.
