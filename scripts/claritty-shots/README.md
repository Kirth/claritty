# claritty-shots: headless screenshots of the real terminal

This harness starts the real Alacritty/Claritty binary on a headless display
server, drives it with scripted keyboard and mouse input, and saves PNG
screenshots of the rendered frames. It exists so UI work can be reviewed on a
build box that has no GPU and no display: rendering goes through Mesa's
software rasterizer (llvmpipe).

## Running it

From a dev machine, through the build box (this builds, runs every scenario
and copies the PNGs back into `target/claritty-shots/` here):

    claritty-remote --fetch target/claritty-shots \
      --sh 'cargo build --release && scripts/claritty-shots/run'

One scenario, both display backends, or another renderer:

    claritty-remote --fetch target/claritty-shots --sh 'cargo build --release && scripts/claritty-shots/run scrollback'
    claritty-remote --fetch target/claritty-shots --sh 'scripts/claritty-shots/run --backend all'
    claritty-remote --fetch target/claritty-shots --sh 'scripts/claritty-shots/run --renderer gles2 search-vi'

`run --help` lists the options:

| option | meaning |
| --- | --- |
| `--bin PATH` | binary to test; default `target/release/alacritty`, else `target/debug/alacritty` |
| `--backend x11\|wayland\|all` | display stack, default `x11` |
| `--renderer glsl3\|gles2\|gles2pure` | sets `debug.renderer`; default: Alacritty picks (glsl3 on llvmpipe) |
| `--out DIR` | output directory, default `target/claritty-shots` |
| `--list` | list the scenarios |

`run` needs the flake's dev shell (tools, the pinned font) and Mesa's
`LIBGL_DRIVERS_PATH`, which `claritty-remote` exports. It exits non-zero when
any scenario fails, after printing the reason and the tail of the Alacritty
and display server logs.

## Output

    target/claritty-shots/<scenario>/<nn>-<name>.png      x11, default renderer
    target/claritty-shots/<scenario>@wayland/...           other backend
    target/claritty-shots/<scenario>@x11-gles2/...         explicit renderer
    .../alacritty.log  harness.log  server.log              next to the shots
    .../failure.png                                         last frame, if the scenario failed

A scenario's directory is wiped when it runs again. Scratch state (private
HOME, PTY recording, captures) is under `target/claritty-shots/.state/`.
Nothing here is checked into git.

## Writing a scenario

A scenario is a bash file in `scenarios/`, sourced after the terminal is up
and the shell has shown its first prompt. Its name is the file name without
`.sh`. Example (`scenarios/scrollback.sh`):

    run_in_term "seq -f 'line %03g' 1 200"
    shot bottom
    mouse_move_cell 50 15
    scroll 5
    shot wheel-up-15
    key shift+Page_Up
    shot shift-pageup

Run it with `scripts/claritty-shots/run <name>`. Any failing helper aborts the
scenario with a message; a scenario must take at least one shot.

Optional header lines, read before Alacritty starts:

    #@size 120x40                       grid size (default 100x30)
    #@option window.opacity=0.9         any `alacritty -o` option, repeatable
    #@colors default                    Claritty's own colors, not those of `alacritty.toml`
    #@shell zsh                         zsh instead of bash, with the shell integration that Claritty
                                        loads by itself; `#@shell zsh rprompt` has a right prompt too
    #@scale 2                           whole-number scale factor (X11 only, skipped on Wayland;
                                        the window must still fit into 1600x1000 pixels)

The status bar is off (`alacritty.toml`), so that its row and the times in it do not change every
shot. `#@option status_bar.enabled=true` turns it on, with `#@option status_bar.position="Top"` above
the terminal. The harness reads these two for its geometry; a scenario that changes them later
sets `BAR_LINES` (0 or 1), `BAR_TOP` and `GRID_LINES` itself. `status-bar-lib.sh` has helpers for it.

A scenario can replace programs that Alacritty starts by putting others in `$STATE/bin`.

### Helpers

Cells are 0-based `COL LINE`; line 0 is the top line of the window.

| helper | what it does |
| --- | --- |
| `run_in_term 'CMD'` | type CMD, press Return, wait until the shell prints its next prompt |
| `start_in_term 'CMD'` | type CMD and press Return without waiting (full-screen or long-running programs) |
| `type_text 'TEXT'` | type TEXT literally, no Return |
| `key COMBO...` | press key combinations in xdotool/keysym syntax: `Return`, `Escape`, `ctrl+shift+Up`, `shift+Page_Up`, `ctrl+c`, `F1`; several are pressed in order |
| `mouse_move_cell COL LINE` | move the pointer to the centre of a cell |
| `click_cell COL LINE [BUTTON]` | move there and click; 1 left (default), 2 middle, 3 right |
| `right_click_cell COL LINE` | the same with the right button |
| `double_click_cell COL LINE` | move there and click twice; leave 400ms to the click before |
| `drag_cells C1 L1 C2 L2 [BUTTON]` | press at one cell, move to the other, release |
| `mouse_down [BUTTON]` / `mouse_up [BUTTON]` | press or release at the current position |
| `scroll N` | N wheel notches at the pointer, positive scrolls up into history (move the pointer over the window first) |
| `resize COLS LINES` | resize the window to a grid size and wait for it |
| `wait_for_text 'TEXT' [N]` | wait until TEXT appeared at least N times in the PTY output |
| `wait_for_prompt [N]` | wait for the shell's next (or N-th) prompt |
| `shot NAME` | wait for a stable frame and save `<nn>-NAME.png` |
| `sleep_ms N` | explicit pause; only for effects that have no observable condition |
| `wait_for_input` | wait until the current prompt is printed and takes input (needs the shell integration) |
| `close_terminal` | `exit` the shell and wait for the terminal to quit, which writes out the history |
| `start_terminal` | start the terminal again after `close_terminal` (the harness starts the first one) |
| `claritty_history ARGS` | `alacritty history ARGS` on the private database of the run |
| `history_expect FILTER` | fail unless the jq filter holds for all recorded commands, oldest first |
| `log 'MSG'` / `fail 'MSG'` | write to `harness.log` / abort the scenario |

Variables: `$GRID_COLS $GRID_LINES` (grid), `$CELL_W $CELL_H` (cell size in
pixels), `$WIN_X $WIN_Y $WIN_W $WIN_H` (window), `$OUT_DIR` (where the shots
go), `$HERE` (this directory), `$STATE` (scratch dir),
`$TIMEOUT` (seconds per wait, default 20, can be changed in a scenario),
`$BACKEND`.

`wait_for_text` searches the raw bytes the shell wrote to the terminal
(Alacritty's `--ref-test` recording, see below). That includes the echo of
what was typed, so for a sentinel use something the command line does not
contain literally, e.g. `run_in_term "echo DO''NE"` and
`wait_for_text DONE`. Escape sequences can split text, so wait for plain
words.

## How it works

- **Window and grid.** `alacritty.toml` fixes everything that affects pixels:
  100x30 grid, padding 8x6 without dynamic padding, no decorations, DejaVu Sans
  Mono 11 (cell 9x18 px), Alacritty's default palette spelled out, a
  non-blinking block cursor (text fields of the overlay follow it),
  `TERM=xterm-256color`, no map of commands at the right edge (it would show in every shot taken
  while scrolled up; the `block-map*` scenarios turn it on). Cell coordinates are turned into pixels from the live
  window geometry: width = cols x cell + 2 x padding.
- **Fonts.** A private `fonts.conf` lists only the Nix-provided DejaVu
  directory (`$CLARITTY_SHOTS_FONT_DIR` from `flake.nix`), so the host's fonts
  never matter.
- **Shell.** Alacritty runs with a scrubbed environment (`env -i` plus what it
  needs to reach the display and Mesa), a private HOME under `.state/` with a
  fixed `~/demo` directory (fixed names, sizes and mtimes), and
  `bash --noprofile --rcfile shell/bashrc`: prompt `demo@claritty:~/demo$`,
  and a `PROMPT_COMMAND` that appends to `$STATE/prompts`, which is what
  `run_in_term` waits on. Scenarios with `#@shell zsh` run zsh with `shell/zshrc`
  as `~/.zshrc`, the same prompt and aliases. `alacritty.toml` turns off the managed prompt and
  context rows, which are on by default; `context-*` and `prompt-managed*` turn them on.
- **PTY output.** Alacritty is started with `--ref-test`, which makes its PTY
  reader thread also write every byte it reads to `./alacritty.recording` (the
  harness runs it in `$STATE`). On exit it also writes `grid.json` and friends
  there; there is no other effect. No Alacritty code was changed for this.
- **Settling.** `shot` sleeps `SETTLE` (0.15s) once, then captures until two
  captures 0.1s apart are identical. That is the only time-based wait.
- **Blank frames.** A shot that comes out a single colour fails the scenario.

### X11 backend (default)

Xvfb (no window manager), input through XTEST with `xdotool`, captures of the
window with ImageMagick `import`. The window gets focus with
`xdotool windowfocus`. GL: Alacritty picks GLX on X11 (Mesa, llvmpipe);
the harness sets `GBM_BACKENDS_PATH` and puts Mesa's `lib` on
`LD_LIBRARY_PATH` so that both GLX and EGL find Mesa on a non-NixOS host.

Quirk: XTEST's pointer has no smooth-scroll valuators, so wheel notches are
button 4/5 events, and winit 0.30 turns both the press and the release into a
wheel event. `scroll` accounts for this (see `x11.sh`) so that `scroll N` is
exactly N notches; `scenarios/wheel-steps.sh` checks it. For an odd N the pointer
briefly leaves the window and returns, so avoid odd counts during a drag.

### Wayland backend

sway on wlroots' headless backend with the pixman renderer
(`WLR_BACKENDS=headless WLR_RENDERER=pixman`, no input devices), the window
floating at 0,0 without borders, captures with `grim -g <window rect>`.
Alacritty renders through EGL on Wayland (llvmpipe, buffers shared via
wl_shm).

The headless backend has no input devices, and wlroots only gives the seat
the keyboard or pointer capability while such a device exists. So the backend
keeps two virtual devices alive for the whole run:

- a keyboard: one long-lived `wtype -` reading from a FIFO (never written to);
  individual keys and text are sent by separate `wtype` calls. Without it every
  `wtype` call would add and remove the only keyboard, which unfocuses the
  window and drops the first key press.
- a pointer: `vpointer.py`, a small pywayland client using
  wlr-virtual-pointer (absolute motion, buttons, discrete wheel steps). The
  harness generates its protocol bindings at start-up from the XML files the
  flake points at, and talks to it over two FIFOs; every command is
  acknowledged after a roundtrip with the compositor.

## Comparing screenshots

    scripts/claritty-shots/compare A.png B.png [DIFF.png]

Exits 0 and prints `identical` when all pixels match (the PNG bytes may still
differ). Otherwise it exits 1 and prints the number of differing pixels and
their bounding box, for example
`differ: 412 pixels, bbox 27x18+72+36 (of 916x552), diff image B.diff.png`,
and writes a diff image (B faded, changed pixels red). Exit 2 means the
images could not be compared (missing file, different sizes).

Typical use, proving an overlay leaves the terminal untouched:

    shot before-overlay
    key ctrl+shift+p    # open
    shot overlay-open
    key Escape          # close
    shot after-overlay

then `compare 01-before-overlay.png 03-after-overlay.png` must say
`identical`. `compare` can run inside a scenario too:
`"$HERE/compare" "$OUT_DIR/01-a.png" "$OUT_DIR/03-c.png" || fail 'changed'`.

## Troubleshooting

- `timed out ... waiting for prompt`: the command did not finish, or typing
  went to the wrong place. Check `harness.log` and the last shot.
- Look in `alacritty.log` for panics; add `#@option debug.print_events=true`
  to a scenario to log every winit event (key, mouse, wheel) it received.
- `server.log` has the Xvfb or sway output.
- Processes are killed when a scenario ends, also on failure or Ctrl-C.
