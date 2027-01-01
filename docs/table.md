# Table panel

When a command prints a table, Claritty can show it in a panel that sorts and filters the rows:

    NAME        READY   STATUS             AGE
    web-10      1/1     Running            5d
    web-2       0/1     CrashLoopBackOff   45m

Press *Ctrl+Shift+T* (*Cmd+Shift+T* on macOS), or move the mouse to the row of the command and click
the button with the small table. The key takes the table below the mouse, or else the last one on the
screen. It needs [shell integration](shell-integration.md), like everything that works on the output of
a command.

The panel shows what was printed, with its colors. It runs nothing and changes nothing in the terminal.
While the command still runs, new rows appear in it.

## Keys

| Key | What it does |
|-----|--------------|
| *Up*, *Down*, *PgUp*, *PgDn*, *Home*, *End* | choose a row |
| *Left*, *Right* | choose a column; left of the first one is the whole row |
| *Enter*, double click | what a double click on the first link of the row does in the terminal; copies the row, or the chosen cell, if there is none |
| *F10*, *Menu*, right click | the menu of that link |
| *Ctrl+C* | copy the row, or the chosen cell |
| *Ctrl+T* | copy all rows that are shown, with tabs in between, for a spreadsheet |
| *Ctrl+S* | sort by the chosen column |
| *Tab* | the next table, if the command printed several |
| *Esc* | clear the filter, then close |

## Sorting

Click the name of a column: ascending, descending, and then as it was printed. With *Shift* the column
decides between rows that are the same in those before.

Values are compared by what they mean: numbers, percentages, sizes (`512Mi`, `1.2G`), durations and ages
(`5d3h`, `2 days ago`, `Up 3 hours`), fractions (`2/3`), dates, IP addresses and versions. Everything else
is text, where `web-2` comes before `web-10`. Values that are not like the others of their column come
behind them, and empty ones (`-`, `<none>`) last.

## Filtering

Type to keep only some rows. All words have to be in the row, in any order.

| Filter | Finds rows |
|--------|------------|
| `web run` | with both |
| `-web` | without it |
| `status:crash` | with it in a column whose name starts with `status` |
| `-status:run` | without it there |
| `"2 days"` | with exactly this |
| `Run` | a capital letter makes case matter |

## What is a table

There has to be a header, at least two columns and two rows. The columns are either below each other with
blanks in between, separated by tabs, or drawn with lines like those of `psql` and `mysql`. `kubectl get`,
`docker ps`, `df`, `ps aux`, `free`, `lsblk`, `ss` and `helm list` all print such tables.

A wrong table is worse than none. So at least nine of ten lines have to fit, and the header has to look
like one: all in capitals, or above a column of numbers, sizes or the like. Lines in between that do not
fit are kept as they are, and come last when sorted. The output of `ls` is never a table: without a
header there are no names for the columns of `ls -l`.

Limits:

- Only output that is still in the scrollback is there. If its start is gone, so is the header, and there
  is no button. If that happens while the panel is open, it says so and keeps the rows it has.
- The button and the key look at the first 200 lines of the output.
- The panel has the first 20,000 lines. It says so if there are more.
- `ss` prints the names of its last two columns without a space, so they are one column.

## Configuration

    [blocks]
    table = true

Without it there is no button, and the key does nothing. The action is `ToggleTablePanel`, see
`man 5 alacritty-bindings`.

## For developers

- `claritty_core/src/table/` is the logic without a terminal: `detect.rs` finds tables in lines of text,
  `value.rs` knows what values mean, `filter.rs` and `arrange.rs` choose and sort rows.
- `alacritty/src/claritty/overlay/table/`: `source.rs` reads the output off the grid, a few milliseconds
  per frame. `worker.rs` is the thread that finds and arranges. `view.rs` draws the rows in view.

Links in a row are those of the [helpers](helpers.md). The panel has no interface for them. It asks the
layer for links about cells of the grid, one after the other: the chosen cell first, then the start of
each of the others. They are read as if the mouse was there, and the first one with a link counts. So a
helper that finds something in the terminal needs nothing else to work in the panel, as long as it finds
it at the first character of a cell.
