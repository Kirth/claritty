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
| Entities | `entity.rs`, `resolve.rs`, `details.rs`, `command.rs` | What an item stands for: whether it exists, its metadata, what can be done with it, and all safety rules. The file system is only used on worker threads. |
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
is no link the terminal handles every click. That includes text which is not known to be a link
*yet*, because the file system did not answer before the click: nothing waits for it. While text is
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

`matches` gets a single command after quotes were removed and wrappers like `sudo` or `command` were
skipped. Pipelines, lists of commands and redirected output never get there. Words that contain
something only the shell knows, like `*.rs` or `$DIR`, are marked `opaque`. **Refuse options you do
not know.** The default helper is better than a wrong reading.

`parse` returns the items on one line. Each has the range of characters that becomes the link and an
`Entity`. Relative paths start at the directory the command ran in. `Expect` says what has to be there
for the item to become a link: `Existing` follows symbolic links, `Listed` also accepts broken ones,
`ListedFile` rejects directories. If the same text can mean two things, return both items, the better
one first.

If the meaning of a line depends on what is above it, `rows.paragraph()` returns the first 8 lines of
the paragraph (lines without a blank one in between). It is `None` if the paragraph starts more than
4096 rows above, or if that was dropped from the scrollback. Return nothing in that case.

### What it costs

Output is parsed when the pointer is on it, one line at a time, while the terminal is locked. How much
was printed makes no difference. The items of the last line are kept until its text, the first line of
its paragraph, or the number of columns changes. So `parse` may take some microseconds, but not more,
and must not keep anything between calls. To measure it:

    cargo test --release -p alacritty measure_large_listing -- --ignored --nocapture

### Tests

Test the parser with output the command really printed, not with what it is expected to print:
`helpers/ls/fixtures.txt` has the output of many `ls` commands, captured from a terminal of 80 columns,
and `helpers/ls/tests.rs` checks that every layout leads to the same files. Also test lines that must
not have items, such as error messages. `scripts/claritty-shots/scenarios/helpers-ls.sh` tries it with
a real shell and pointer.

## Safety rules

Anyone can write to a terminal: a file downloaded from somewhere, a log, a program on another machine.
A helper must not make its output more trusted than any other. These rules are enforced below the
helpers, and have to stay that way:

1. **Nothing is offered until it was found to exist.** A helper only makes proposals.
2. **Nothing from the output is executed.** Actions put text at the prompt, where it can be read
   before pressing Return, with paths in single quotes. There are exactly two commands that also run,
   `cd '<path>'` and `ls -l '<path>'`, for a directory on this machine that was found to exist. They
   do so only if the shell integration says that nothing was typed at the prompt: a click never runs
   what the user typed. `links.execute = false` turns this off. One more action hands a file to the
   desktop's default application. For executables and launchers that is never what a double click or
   a click with *Control* does, it has to be picked from the menu.
3. **Paths that could mislead are dropped**, like those with control characters or characters that
   change the direction of text.
4. **Output of other machines has no local paths.** That is output of blocks from another host, and of
   commands like `ssh` or `docker exec`, also behind an alias.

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
- `ls` in pipelines and lists (`ls | head`, `cd src && ls`),
- shell functions around `ls`, since only aliases are reported by the shell,
- other programs, like `eza`, `exa` and `lsd`: their icons, trees and quoting are different.

Other limits:

- With variables, globs or command substitutions as only argument it is not known what was listed. Names
  are looked for in the working directory, and those that are not there are no links.
- `ls` of other systems does not quote names. There, names that contain two blanks in a row are not
  found in columns, and neither are names in columns that are only one blank apart.
- Settings in the environment of the shell (`QUOTING_STYLE`, `TIME_STYLE`) are not known, only those in
  front of the command.
- The function `ls` that comes with fish adds `-F` without a trace. `*`, `|` and `/` behind names are
  recognised anyway, `@` and `=` are not.
