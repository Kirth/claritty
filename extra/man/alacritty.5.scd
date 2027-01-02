ALACRITTY(5)

# NAME

Alacritty - TOML configuration file format.

# SYNTAX

Alacritty's configuration file uses the TOML format. The format's specification
can be found at _https://toml.io/en/v1.1.0_.

# LOCATION

Claritty doesn't create the config file for you, but it looks for one in the
following locations on UNIX systems and uses the first one it finds:

. _$XDG_CONFIG_HOME/claritty/claritty.toml_
. _$HOME/.config/claritty/claritty.toml_
. _$XDG_CONFIG_HOME/alacritty/alacritty.toml_
. _$XDG_CONFIG_HOME/alacritty.toml_
. _$HOME/.config/alacritty/alacritty.toml_
. _$HOME/.alacritty.toml_
. _/etc/alacritty/alacritty.toml_

On Windows, the config file will be looked for in:

. _%APPDATA%\\claritty\\claritty.toml_
. _%APPDATA%\\alacritty\\alacritty.toml_

Only one of them is read: with a _claritty.toml_ the one of Alacritty is ignored
entirely. To share settings between them, import it:

	*[general]*++
import = [_"~/.config/alacritty/alacritty.toml"_]

# GENERAL

This section documents the *[general]* table of the configuration file.

*import* = [_"<string>"_,]

	Import additional configuration files.

	Imports are loaded in order, skipping all missing files, with the importing
	file being loaded last. If a field is already present in a previous import,
	it will be replaced.

	All imports must either be absolute paths starting with _/_, paths relative
	to the user's home directory starting with _~/_, or paths relative from the
	current config file.

	Example:
		import = [++
	_"~/.config/alacritty/base16-dark.toml"_,++
	_"~/.config/alacritty/keybindings.toml"_,++
	_"alacritty-theme/themes/gruvbox_dark.toml"_,++
]

*working_directory* = _"<string>"_ | _"None"_

	Directory the shell is started in. When this is unset, or _"None"_, the
	working directory of the parent process will be used.

	Default: _"None"_

*live_config_reload* = _true_ | _false_

	Live config reload (changes require restart)

	Default: _true_

*ipc_socket* = _true_ | _false_ # _(unix only)_

	Offer IPC using _alacritty msg_

	Default: _true_

# ENV

All key-value pairs in the *[env]* section will be added as environment variables
for any process spawned by Alacritty, including its shell. Some entries may
override variables set by alacritty itself.

Example:
	*[env]*++
WINIT_X11_SCALE_FACTOR = _"1.0"_

These variables are set for processes in the terminal:

*TERM*
	_alacritty_ if there is a terminfo entry for it, otherwise _xterm-256color_.
*COLORTERM*
	_truecolor_
*TERM_PROGRAM*
	_claritty_
*TERM_PROGRAM_VERSION*
	Version of Claritty.
*ALACRITTY_WINDOW_ID*, *ALACRITTY_LOG*, *ALACRITTY_SOCKET*
	ID of the window, path of the log file and path of the IPC socket, under the
	same names as in Alacritty.

# WINDOW

This section documents the *[window]* table of the configuration file.

*dimensions* = { columns = _<integer>_, lines = _<integer>_ }

	Window dimensions (changes require restart).

	Number of lines/columns (not pixels) in the terminal. Both lines and columns
	must be non-zero for this to take effect. The number of columns must be at
	least _2_, while using a value of _0_ for columns and lines will fall back
	to the window manager's recommended size

	The row of the status bar is added to these, see *STATUS BAR*.

	Default: { columns = _0_, lines = _0_ }

*position* = _"None"_ | { x = _<integer>_, y = _<integer>_ } # _(has no effect on Wayland)_

	Window startup position.

	Specified in number of pixels.

	If the position is _"None"_, the window manager will handle placement.

	Default: _"None"_

*padding* = { x = _<integer>_, y = _<integer>_ }

	Blank space added around the window in pixels. This padding is scaled
	by DPI and the specified value is always added at both opposing sides.

	Default: { x = _14_, y = _6_ }

*dynamic_padding* = _true_ | _false_

	Spread additional padding evenly around the terminal content.

	Default: _false_

*decorations* = _"Full"_ | _"None"_ | _"Transparent"_ | _"Buttonless"_

	Window decorations.

	*Full*
		Borders and title bar.
	*None*
		Neither borders nor title bar.
	*Transparent* _(macOS only)_
		Title bar, transparent background and title bar buttons.
	*Buttonless* _(macOS only)_
		Title bar, transparent background and no title bar buttons.

	Default: _"Full"_

*opacity* = _<float>_

	Background opacity as a floating point number from _0.0_ to _1.0_. The value
	_0.0_ is completely transparent and _1.0_ is opaque.

	Default: _1.0_

*background_image* = { path = _"<string>"_, opacity = _<float>_, fit = _"<fit>"_, anchor = _"<anchor>"_ }

	Image behind the text, drawn by Claritty itself. It covers the whole window,
	including padding and status bar. Cells with their own background color cover
	the image, as they do with a translucent window. If *opacity* of the window is
	below _1.0_, image and background color are translucent together.

	*path* = _"<string>"_

		PNG or JPEG file. Paths are relative to the directory of the main
		configuration file, and _~/_ is the home directory. Without this there is no
		image.

		The file is loaded in the background. It is loaded again if it changed when
		the configuration is reloaded. Files can have up to 64 MiB and 100 million
		pixels. Images with a side of more than 8192 pixels, or more than the GPU
		supports, are scaled down. The orientation in Exif data is ignored.

		Default: _"None"_

	*opacity* = _<float>_

		How much the image covers the background color, from _0.0_ to _1.0_.

		Default: _0.35_

	*fit* = _"Cover"_ | _"Contain"_ | _"Stretch"_ | _"Tile"_ | _"Center"_

		*Cover*
			Scale the image to fill the window, and cut off what does not fit.
		*Contain*
			Scale the image to show all of it, with the background color next to it.
		*Stretch*
			Scale the image to the window without keeping its aspect ratio.
		*Tile*
			Repeat the image from the top left corner, without scaling it.
		*Center*
			Show the image once, without scaling it.

		A pixel of an image that is not scaled is a physical pixel of the screen.

		Default: _"Cover"_

	*anchor* = _"Center"_ | _"TopLeft"_ | _"Top"_ | _"TopRight"_ | _"Left"_ | _"Right"_ | _"BottomLeft"_ | _"Bottom"_ | _"BottomRight"_

		Part of the window the image is aligned with if it has another size. With
		_Cover_ this is the part of the image that stays visible. Not used for
		_Stretch_ and _Tile_.

		Default: _"Center"_

	Example:
		*[window.background_image]*++
path = _"~/Pictures/waves.png"_++
opacity = _0.35_

*blur* = _true_ | _false_ # _(works on macOS/KDE Wayland)_

	Request compositor to blur content behind transparent windows.

	Default: _false_

*startup_mode* = _"Windowed"_ | _"Maximized"_ | _"Fullscreen"_ | _"SimpleFullscreen"_

	Startup mode (changes require restart)

	*Windowed*
		Regular window.
	*Maximized*
		The window will be maximized on startup.
	*Fullscreen*
		The window will be fullscreened on startup.
	*SimpleFullscreen* _(macOS only)_
		Same as _Fullscreen_, but you can stack windows on top.

	Default: _"Windowed"_

*title* = _"<string>"_

	Window title.

	Default: _"Claritty"_

*dynamic_title* = _true_ | _false_

	Allow terminal applications to change Alacritty's window title.

	Default: _true_

*class* = { instance = _"<string>"_, general = _"<string>"_ } # _(Linux/BSD only)_

	Window class.

	On Wayland, *general* is used as _app\_id_ and *instance* is ignored.

	Rules of window managers and compositors match on this. Those written for
	Alacritty have to be changed to _Claritty_, or set both to _"Alacritty"_ here.

	Default: { instance = _"Claritty"_, general = _"Claritty"_ }

*decorations_theme_variant* = _"Dark"_ | _"Light"_ | _"None"_

	Override the variant of the System theme/GTK theme/Wayland client side
	decorations. Set this to _"None"_ to use the system's default theme variant.

	Default: _"None"_

*resize_increments* = _true_ | _false_ # _(works on macOS/X11/Wayland)_

	Prefer resizing window by discrete steps equal to cell dimensions.

	Default: _false_

*option_as_alt* = _"OnlyLeft"_ | _"OnlyRight"_ | _"Both"_ | _"None"_ # _(macOS only)_

	Make _Option_ key behave as _Alt_.

	Default: _"None"_

*level* = _"Normal"_ | _"AlwaysOnTop"_

	Sets window level.

	*Normal*
		Window adheres to system's default z-order.
	*AlwaysOnTop*
		Window is a toplevel window.

	Default: _"Normal"_

Example:
	*[window]*++
padding = { x = _3_, y = _3_ }++
dynamic_padding = _true_++
opacity = _0.9_


# SCROLLING

This section documents the *[scrolling]* table of the configuration file.

*history* = _<integer>_

	Maximum number of lines in the scrollback buffer.++
Specifying _0_ will disable scrolling.++
Limited to _100000_.

	Default: _10000_

*multiplier* = _<integer>_

	Number of line scrolled for every input scroll increment.

	Default: _3_

# FONT

This section documents the *[font]* table of the configuration file.

*normal* = { family = _"<string>"_, style = _"<string>"_ }

	Default:
		Linux/BSD: { family = _"monospace"_, style = _"Regular"_ }++
Windows:   { family = _"Consolas"_,  style = _"Regular"_ }++
macOS:     { family = _"Menlo"_,     style = _"Regular"_ }

*bold* = { family = _"<string>"_, style = _"<string>"_ }

	If the family is not specified, it will fall back to the value specified for
	the normal font.

	Default: { style = _"Bold"_ }

*italic* = { family = _"<string>"_, style = _"<string>"_ }

	If the family is not specified, it will fall back to the value specified for
	the normal font.

	Default: { style = _"Italic"_ }

*bold_italic* = { family = _"<string>"_, style = _"<string>"_ }

	If the family is not specified, it will fall back to the value specified for
	the normal font.

	Default: { style = _"Bold Italic"_ }

*size* = _<float>_

	Font size in points.

	Default: _11.25_

*offset* = { x = _<integer>_, y = _<integer>_ }

	Offset is the extra space around each character. _y_ can be thought of as
	modifying the line spacing, and _x_ as modifying the letter spacing.

	Default: { x = _0_, y = _0_ }

*glyph_offset* = { x = _<integer>_, y = _<integer>_ }

	Glyph offset determines the locations of the glyphs within their cells with
	the default being at the bottom. Increasing _x_ moves the glyph to the
	right, increasing _y_ moves the glyph upward.

*builtin_box_drawing* = _true_ | _false_

	When _true_, Alacritty will use a custom built-in font for box drawing
	characters (Unicode points _U+2500_ - _U+259F_), legacy computing symbols
	(_U+1FB00_ - _U+1FB3B_), and powerline symbols (_U+E0B0_ - _U+E0B3_).

	Default: _true_

# COLORS

This section documents the *[colors]* table of the configuration file.

Colors are specified using their hexadecimal values with a _#_ prefix: _#RRGGBB_.

*primary*

	This section documents the *[colors.primary]* table of the configuration file.

	*foreground* = _"<string>"_

		Default: _"#f7f3df"_

	*background* = _"<string>"_

		Default: _"#0c0211"_

	*dim_foreground* = _"<string>"_

		If this is not set, the color is automatically calculated based on the
		foreground color.

		Default: _"#a3a093"_

	*bright_foreground* = _"<string>"_

		This color is only used when _draw\_bold\_text\_with\_bright\_colors_ is
		_true_.

		If this is not set, the normal foreground will be used.

		Default: _"None"_

*cursor* = { text = _"<string>"_, cursor = _"<string>"_ }

	Colors which should be used to draw the terminal cursor.

	Allowed values are hexadecimal colors like _#ff00ff_, or
	_CellForeground_/_CellBackground_, which references the affected cell.

	Default: { text = _"CellBackground"_, cursor = _"#fd9c82"_ }

*vi_mode_cursor* = { text = _"<string>"_, cursor = _"<string>"_ }

	Colors for the cursor when the vi mode is active.

	Allowed values are hexadecimal colors like _#ff00ff_, or
	_CellForeground_/_CellBackground_, which references the affected cell.

	Default: { text = _"CellBackground"_, cursor = _"CellForeground"_ }

*search*

	This section documents the *[colors.search]* table of the configuration.

	Allowed values are hexadecimal colors like _#ff00ff_, or
	_CellForeground_/_CellBackground_, which references the affected cell.

	*matches* = { foreground = _"<string>"_, background = _"<string>"_ }

		Default: { foreground = _"#181818"_, background = _"#ac4242"_ }

	*focused_match* = { foreground = _"<string>"_, background = _"<string>"_ }

		Default: { foreground = _"#181818"_, background = _"#f4bf75"_ }

*hints*

	This section documents the *[colors.hints]* table of the configuration.

	*start* = { foreground = _"<string>"_, background = _"<string>"_ }

		First character in the hint label.

		Allowed values are hexadecimal colors like _#ff00ff_, or
		_CellForeground_/_CellBackground_, which references the affected cell.

		Default: { foreground = _"#181818"_, background = _"#f4bf75"_ }

	*end* = { foreground = _"<string>"_, background = _"<string>"_ }

		All characters after the first one in the hint label.

		Allowed values are hexadecimal colors like _#ff00ff_, or
		_CellForeground_/_CellBackground_, which references the affected cell.

		Default: { foreground = _"#181818"_, background = _"#ac4242"_ }

*line_indicator* = { foreground = _"<string>"_, background = _"<string>"_ }

	Color used for the indicator displaying the position in history during
	search and vi mode.

	Setting this to _"None"_ will use the opposing primary color.

	Default: { foreground = _"None"_, background = _"None"_ }

*footer_bar* = { foreground = _"<string>"_, background = _"<string>"_ }

	Color used for the footer bar on the bottom, used by search regex input,
	hyperlink URI preview, etc.

	Default: { foreground = _"#0c0211"_, background = _"#f7f3df"_ }

*selection* = { text = _"<string>"_, background = _"<string>"_ }

	Colors used for drawing selections.

	Allowed values are hexadecimal colors like _#ff00ff_, or
	_CellForeground_/_CellBackground_, which references the affected cell.

	Default: { text = _"CellBackground"_, background = _"CellForeground"_ }

*normal*

	This section documents the *[colors.normal]* table of the configuration.

	*black* = _"<string>"_
		Default: _"#2a1b36"_
	*red* = _"<string>"_
		Default: _"#fb6c7e"_
	*green* = _"<string>"_
		Default: _"#75f8c6"_
	*yellow* = _"<string>"_
		Default: _"#f9e894"_
	*blue* = _"<string>"_
		Default: _"#8fa6ff"_
	*magenta* = _"<string>"_
		Default: _"#b38def"_
	*cyan* = _"<string>"_
		Default: _"#7fd8f0"_
	*white* = _"<string>"_
		Default: _"#f7f3df"_

*bright*

	This section documents the *[colors.bright]* table of the configuration.

	*black* = _"<string>"_
		Default: _"#8b7798"_
	*red* = _"<string>"_
		Default: _"#ff9cb8"_
	*green* = _"<string>"_
		Default: _"#a6ffdd"_
	*yellow* = _"<string>"_
		Default: _"#fff3b8"_
	*blue* = _"<string>"_
		Default: _"#b3c2ff"_
	*magenta* = _"<string>"_
		Default: _"#d2b3ff"_
	*cyan* = _"<string>"_
		Default: _"#ade9fa"_
	*white* = _"<string>"_
		Default: _"#ffffff"_

*dim*

	This section documents the *[colors.dim]* table of the configuration.

	If the dim colors are not set, they will be calculated automatically based
	on the _normal_ colors.

	*black* = _"<string>"_
		Default: _"#1c1224"_
	*red* = _"<string>"_
		Default: _"#a74854"_
	*green* = _"<string>"_
		Default: _"#4ea584"_
	*yellow* = _"<string>"_
		Default: _"#a69b63"_
	*blue* = _"<string>"_
		Default: _"#5f6faa"_
	*magenta* = _"<string>"_
		Default: _"#775e9f"_
	*cyan* = _"<string>"_
		Default: _"#5590a0"_
	*white* = _"<string>"_
		Default: _"#a5a295"_

*indexed_colors* = [{ index = _<integer>_, color = _"<string>"_ },]

	The indexed colors include all colors from 16 to 256.
	When these are not set, they're filled with sensible defaults.

	Default: _[]_

*transparent_background_colors* = _true_ | _false_

	Whether or not _window.opacity_ applies to all cell backgrounds, or only to
	the default background. When set to _true_ all cells will be transparent
	regardless of their background color.

	Default: _false_

*draw_bold_text_with_bright_colors* = _true_ | _false_

	When _true_, bold text is drawn using the bright color variants.

	Default: _false_

# BELL

This section documents the *[bell]* table of the configuration file.

*animation* = _"Ease"_ | _"EaseOut"_ | _"EaseOutSine"_ | _"EaseOutQuad"_ | _"EaseOutCubic"_
\| _"EaseOutQuart"_ | _"EaseOutQuint"_ | _"EaseOutExpo"_ | _"EaseOutCirc"_ | _"Linear"_

	Visual bell animation effect for flashing the screen when the visual bell is rung.

	Default: _"Linear"_

*duration* = _<integer>_

	Duration of the visual bell flash in milliseconds. A `duration` of `0` will
	disable the visual bell animation.

	Default: _0_

*color* = _"<string>"_

	Visual bell animation color.

	Default: _"#ffffff"_

*command* = _"<string>"_ | { program = _"<string>"_, args = [_"<string>"_,] }

	This program is executed whenever the bell is rung.

	When set to _"None"_, no command will be executed.

	Default: _"None"_

# SELECTION

This section documents the *[selection]* table of the configuration file.

*semantic_escape_chars* = _"<string>"_

	This string contains all characters that are used as separators for
	"semantic words" in Alacritty.

	Default: _",│`|:\\"' ()[]{}<>\\t"_

*save_to_clipboard* = _true_ | _false_

	When set to _true_, selected text will be copied to the primary clipboard.

	Default: _false_

# CURSOR

This section documents the *[cursor]* table of the configuration file.

*style* = { *<shape>*, *<blinking>* }

	*shape* = _"Block"_ | _"Underline"_ | _"Beam"_

		Default: _"Block"_

	*blinking* = _"Never"_ | _"Off"_ | _"On"_ | _"Always"_

		*Never*
			Prevent the cursor from ever blinking
		*Off*
			Disable blinking by default
		*On*
			Enable blinking by default
		*Always*
			Force the cursor to always blink

		Default: _"Off"_

*vi_mode_style* = { *<shape>*, *<blinking>* } | _"None"_

	If the vi mode cursor style is _"None"_ or not specified, it will fall back to
	the active value of the normal cursor.

	Default: _"None"_

*blink_interval* = _<integer>_

	Cursor blinking interval in milliseconds.

	Default: _750_

*blink_timeout* = _<integer>_

	Time after which cursor stops blinking, in seconds.

	Specifying _0_ will disable timeout for blinking.

	Default: _5_

*unfocused_hollow* = _true_ | _false_

	When this is _true_, the cursor will be rendered as a hollow box when the
	window is not focused.

	Default: _true_

*thickness* = _<float>_

	Thickness of the cursor relative to the cell width as floating point number
	from _0.0_ to _1.0_.

	Default: _0.15_

# TERMINAL

This section documents the *[terminal]* table of the configuration file.

*shell* = _"<string>"_ | { program = _"<string>"_, args = [_"<string>"_,] }

	You can set _shell.program_ to the path of your favorite shell, e.g.
	_/bin/zsh_. Entries in _shell.args_ are passed as arguments to the shell.

	Default:
		Linux/BSD/macOS: _$SHELL_ or the user's login shell, if _$SHELL_ is unset++
Windows: _"powershell"_

	Example:
		*shell* = { program = _"/bin/zsh"_, args = [_"-l"_] }

*osc52* = _"Disabled"_ | _"OnlyCopy"_ | _"OnlyPaste"_ | _"CopyPaste"_

	Controls the ability to write to the system clipboard with the _OSC 52_
	escape sequence. While this escape sequence is useful to copy contents
	from the remote server, allowing any application to read from the clipboard
	can be easily abused while not providing significant benefits over
	explicitly pasting text.

	Default: _"OnlyCopy"_

# SHELL INTEGRATION

This section documents the *[shell_integration]* table of the configuration file.

The shell integration makes the shell report its prompts, commands, exit statuses
and working directory. It is loaded into the shell without changes to its startup
files. Commands started with _-e_ are never touched.

Setting _CLARITTY_SHELL_INTEGRATION=0_ in the environment also disables it.

*enabled* = _true_ | _false_

	Load the integration into supported shells.

	Default: _true_

*bash* = _true_ | _false_

	Load the integration into bash.

	Default: _true_

*zsh* = _true_ | _false_

	Load the integration into zsh.

	Default: _true_

*fish* = _true_ | _false_

	Load the integration into fish.

	Default: _true_

# SCOPES

This section documents the *[scopes]* table of the configuration file.

Shells started from other shells, like the ones of _ssh_ or _nix-shell_, are
*scopes*. The shell integration puts functions around the commands that start
them, which tell Claritty where a shell is and when it is gone. Everything else
these commands are used for is passed on to them as it is. Functions of the same
name in the startup files take precedence.

Changes apply to shells started afterwards, except for *indent* and
*indent_levels*.

*enabled* = _true_ | _false_

	Announce shells inside of shells. This includes _bash_, _zsh_ and _fish_, which
	have no option of their own.

	Default: _true_

*wrap_ssh* = _true_ | _false_

	Announce shells of _ssh_ and _mosh_.

	Default: _true_

*wrap_nix* = _true_ | _false_

	Announce shells of _nix-shell_, _nix develop_ and _nix shell_.

	Default: _true_

*wrap_kubectl* = _true_ | _false_

	Announce shells in pods: _kubectl exec_, _debug_ and _attach_ with _-it_.

	Default: _true_

*wrap_docker* = _true_ | _false_

	Announce shells in containers: _docker_ or _podman_, _exec_ and _run_ with _-it_.

	Default: _true_

*wrap_sudo* = _true_ | _false_

	Announce shells of other users: _sudo -i_, _sudo -s_, _sudo su_ and _su_.

	Default: _true_

*keepalive* = _true_ | _false_

	Have _ssh_ end a lost connection after a minute, unless _ServerAliveInterval_ is
	configured for the host.

	Default: _true_

*ssh_exclude* = [_"<string>"_,]

	Hosts for which _ssh_ and _mosh_ are left alone. In patterns _\*_ is any text and
	_?_ one character. They are compared with the host as it is typed, and with its
	address according to the configuration of _ssh_.

	Default: _[]_

*remote_integration* = _true_ | _false_

	Load the shell integration on hosts reached with _ssh_, and on those reached from
	there, if the login shell is bash or zsh. The scripts are sent as a part of the
	command line for the host and are removed from it once the shell has read them.

	If a host does not accept that, Claritty connects again without it.

	Default: _true_

*remote_exclude* = [_"<pattern>"_,]

	Hosts for which that is not done. Patterns can contain _\*_ and _?_, and apply to the
	host as given to _ssh_ and to its address in the configuration of _ssh_. With a user in
	front, as in _"admin@switch-\*"_, they only apply to that user. _git@\*_ is always
	excluded.

	Default: _[]_

*container_integration* = _true_ | _false_

	Have shells that are opened with _exec_ of _kubectl_, _docker_ or _podman_ report
	their prompts, if they are _sh_, _ash_, _dash_ or _bash_. They are started with a script
	as an argument, which changes the prompt and writes no files.

	Default: _true_

*container_exclude* = [_"<pattern>"_,]

	Contexts of Kubernetes, and containers of _docker_ and _podman_, for which that is not
	done. Patterns can contain _\*_ and _?_.

	Default: _[]_

*remote_remember_failures* = _true_ | _false_

	Remember hosts that did not accept it for 30 days, in
	_$XDG_STATE_HOME/claritty/remote-refused_.

	Default: _true_

*remote_motd* = _true_ | _false_

	Print the message of the day of the host, which servers leave out for sessions with
	the integration.

	Default: _true_

*indent* = _<float>_

	Columns by which the rows of a shell are drawn further to the right than those of
	the shell it was started from, up to _4.0_. Lines along the rows show the levels.
	Full-screen programs are not moved.

	The room for *indent_levels* of them is kept free at the right edge of the window at
	all times, rounded up to whole columns. _0.0_ turns this off.

	Default: _0.75_

*indent_levels* = _<integer>_

	Levels of shells after which rows are not moved any further, up to _15_.

	Default: _4_

# PRODUCTION

This section documents the *[production]* table of the configuration file.

Hosts and Kubernetes contexts where a mistake is expensive. While commands run there
the status bar is red, and risky ones have to be confirmed by pressing Enter again.
Nothing is production until there are patterns in *hosts* or *kube_contexts*.

This prevents accidents, and is not a security boundary: there are many ways to
write a command that are not recognized.

In patterns _\*_ is any text and _?_ one character.

*enabled* = _true_ | _false_

	Default: _true_

*hosts* = [_"<pattern>"_,]

	Hosts that are production. Patterns are compared with the host as it is given to
	_ssh_ and with its address in the configuration of _ssh_, both also with the user in
	front. Only the host that commands run on counts.

	Example: _["prod-\*", "db-prod-\*"]_

	Default: _[]_

*kube_contexts* = [_"<pattern>"_,]

	Kubernetes contexts that are production. This applies to shells in pods, and to
	commands like _kubectl_ in any shell with such a context.

	Default: _[]_

*confirm* = [_"<pattern>"_,]

	Command lines to be confirmed, in addition to the built-in rules.

	Default: _[]_

*allow* = [_"<pattern>"_,]

	Commands that never have to be. Every command of a line has to match.

	Default: _[]_

*disable* = [_"<rule>"_,]

	Built-in rules that are off:

	_rm_

	_dd_

	_mkfs_

	_partition_

	_shutdown_

	_systemctl_

	_service_

	_kill_

	_kubectl_

	_helm_

	_terraform_

	_docker_

	_git_

	_chmod_

	_redirect_

	_sql_

	_firewall_

	_network_

	_crontab_

	_user_

	_packages_

	_nixos-rebuild_

	_find_

	_truncate_

	_overwrite_

	_unknown_

	Default: _[]_

*confirm_all* = _true_ | _false_

	Have everything confirmed that is not known to only read.

	Default: _false_

*hold_without_integration* = _true_ | _false_

	Hold Enter back in shells that do not have the shell integration, going by the keys
	that were typed. This may also happen in other programs that read lines.

	Default: _true_

# PROMPT

This section documents the *[prompt]* table of the configuration file.

With the shell integration, Claritty can take care of the prompt of bash, zsh and
fish: a single symbol in the accent color of the overlay, which is red after a
command failed. What prompts usually tell is shown elsewhere, see *context_rows*
in the *[blocks]* table. Prompts set in startup files or by programs like
_starship_ are not used, and neither are right prompts and mode indicators.

Changes apply to shells started afterwards. To keep the prompt of a single shell,
set the variable _CLARITTY_PROMPT=0_ in it or its startup file. In the environment
of Claritty, this applies to all shells.

*managed* = _true_ | _false_

	Replace the prompt of the shell.

	Default: _true_

*symbol* = _"<string>"_

	The prompt, at most 16 characters. A space is added.

	Default: _"❯"_

*symbol_root* = _"<string>"_

	The prompt of root.

	Default: _"#"_

# HISTORY

This section documents the *[history]* table of the configuration file.

Claritty records every finished command with its directory, host, git branch, exit
status, duration and output in a SQLite database, searchable with *alacritty
history*. It needs the shell integration. Secrets are redacted before anything is
written.

The _ToggleHistorySearch_ action (_Control|Shift|R_ by default) opens a palette over
the terminal which searches the history and previews the recorded output. It starts
with the commands run in the current directory or below it.

[[ *Key*
:[ *Function*
|  _Enter_
:  Paste the command at the prompt without running it
|  _Control|Enter_
:  Paste the command and run it, if nothing is typed at the prompt yet
|  _Tab_
:  Switch between the list and the full output
|  _Up_, _Down_, _PageUp_, _PageDown_, _Home_, _End_
:  Move through the list or the full output
|  _Control|C_, _Control|O_
:  Copy the command, copy its output
|  _Delete_
:  Remove the command from the history, after asking
|  _Control|N_, _Control|P_
:  Like _Down_ and _Up_
|  _Control|F_
:  Open the menu of a filter below the text field, as a click on it does. _Left_ and
   _Right_ go to the other filters, _Up_, _Down_ and _Enter_ choose, _Escape_ closes it
|  _Alt|D_
:  Search this directory or all of them
|  _Alt|E_, _Alt|H_, _Alt|B_, _Alt|T_
:  Filter by exit status, this host, the current git branch, time
|  _F1_, or _?_ in the empty text field
:  Show a cheat sheet of the search syntax and these keys
|  _Escape_
:  Close what is open on top of the palette, or the palette

These keys are fixed. The text cursor of the palette blinks if *cursor.style* makes
the one of the terminal blink.

Changes to *enabled* and *max_output_bytes* apply immediately, also per window with
*alacritty msg config*. The other options apply to all windows and take effect when
the configuration file is reloaded or they are changed with
*alacritty msg config -w -1*.

*enabled* = _true_ | _false_

	Record commands.

	Default: _true_

*path* = _"<string>"_

	Location of the database, an absolute path or one starting with _~/_.
	*alacritty history* uses it as well.

	Default: _$XDG_STATE_HOME/claritty/history.db_ or
	_~/.local/state/claritty/history.db_

*max_age* = _<integer>_

	Delete commands after this many days, _0_ keeps them forever.

	Default: _365_

*max_rows* = _<integer>_

	Number of commands to keep, _0_ for no limit.

	Default: _200000_

*ignore_space_prefix* = _true_ | _false_

	Do not record commands which start with a space.

	Default: _true_

*redact* = [_"<string>"_,]

	Regular expressions whose matches are replaced with _[REDACTED]_ in commands
	and output, in addition to the builtin rules. Invalid expressions are skipped
	with a warning.

	Default: _[]_

*max_output_bytes* = _<integer>_

	Output kept for each command in bytes. Longer output keeps its beginning and
	end. _0_ records no output.

	Default: _524288_

*index_output* = _true_ | _false_

	Keep an index over the recorded output for searches with _out:_. It needs about
	a quarter of the size of the database in addition. After an update, or when this
	is turned on, existing output is indexed in the background. Without the index
	_out:_ only searches the newest 2000 commands that match the rest of the search.

	Default: _true_

# SEARCH SYNTAX

This section documents what can be typed into the history palette and given to
*alacritty history*.

Words are separated by spaces and must all occur in the command, in any order.
Filters have the form _key:value_. Both can be negated, and everything must hold.

[[ *Example*
:[ *Finds commands*
|  _cargo test_
:  with both words
|  _"cargo test"_
:  with exactly this text. Quotes also take the meaning from _\*_, _?_, _:_ and
   from a leading _-_, _!_ or _^_
|  _-word_, _!word_, _-"a phrase"_, _-host:web_
:  that do not match. Words starting with _--_ are not negated
|  _^git_, _push$_
:  that start or end with the word
|  _git\*push_, _v?.txt_
:  with any text in place of _\*_ and one character in place of _?_
|  _exit:fail_, _exit:ok_, _exit:101_, _exit:>0_
:  by exit status
|  _dir:._, _dir:~/src_, _dir:/srv_, _dir:foo\*/_, _dir:\*_
:  by directory, see below
|  _host:web-\*_, _host:._
:  by host, _._ is this one
|  _branch:feat/\*_, _branch:._
:  by git branch, _._ is the current one
|  _in:ssh_, _in:nix,kube_, _-in:sudo_
:  that ran in a shell of this kind or within one: _ssh_, _nix_, _kube_, _docker_,
   _sudo_, _su_ or _shell_
|  _is:prod_
:  that ran in production, also _is:confirmed_, _is:unguarded_ and _is:uncertain_
|  _via:jump-\*_
:  on a host that was reached through this one
|  _as:root_
:  as this user, if they ran in a shell of another user or on another host
|  _time:1h_, _time:today_, _time:7d_
:  that started within this time. Also within a day, _time:2026-12-24_, or from one
   day to another, _time:2026-12-01..2026-12-24_, both of them included
|  _since:2d_, _since:yesterday_, _before:2026-12-01_
:  by start time: an age in _m_, _h_, _d_ or _w_, _today_, _yesterday_, a date, or
   a local time like _2026-12-01T09:30_
|  _took:>30s_, _took:<1s_, _took:>=2m_
:  by duration in _ms_, _s_, _m_ or _h_
|  _out:panicked_, _out:"no such file"_, _out:err\*42_
:  by recorded output. Wildcards stay within a line

Several values, separated by commas or in filters with the same key, are
alternatives: _exit:1,2_. Of negated ones none may match.

Case only matters for words and values with a capital letter.

Directories that start with _/_, _~_, _./_ or _../_, and _._ and _.._ themselves,
include everything below. Others match the names of directories anywhere:

[[ *Example*
:[ *Directories*
|  _dir:foo\*_
:  called _foo_ and something: _/srv/foo1_, not _/srv/foo1/src_
|  _dir:foo\*/_
:  the same and everything below them
|  _dir:foo\*/src_
:  called _src_ directly in one of them
|  _dir:~/src/\*\*/test_
:  _test_ at any depth in _~/src_. _\*_ and _?_ stay within a name, _\*\*_ does not
|  _dir:=._, _dir:=~/src_
:  only this directory, without those below
|  _dir:\*_
:  all of them

The palette searches the current directory and everything below it unless there is a
_dir:_ filter. Its buttons and _Alt_ keys change the filters in the text.

Filters with an invalid value are ignored with a message. Text with a colon that is
not a known filter is an ordinary word.

# OVERLAY

This section documents the *[overlay]* table of the configuration file.

It is about everything Claritty draws on top of the terminal: decorations of
command blocks, menus of links, the status bar and the history palette. Their colors
are those of the terminal: _magenta_ for icons, directories and borders, _red_ for
failures, a mix of _red_ and _yellow_ for the names of commands, and the color of the
cursor for the one in text fields.

*accent* = _"<string>"_ | _"None"_

	Color of what is selected or active, and of what is running. With _"None"_ that is
	_green_ and, as this also stands for success, _magenta_ for what is running. Both
	are changed towards the foreground where they are hard to read.

	Default: _"None"_

# BLOCKS

This section documents the *[blocks]* table of the configuration file.

With shell integration the terminal knows where the output of a command starts
and ends. These options control how such command blocks are shown. The
_PreviousPrompt_, _NextPrompt_, _PreviousFailedCommand_, _NextFailedCommand_ and
_CopyLastCommandOutput_ actions work independently of them, and
_ToggleTablePanel_ only depends on *table*.

*enabled* = _true_ | _false_

	Decorate command blocks: a stripe at the left edge colored by exit status,
	a tint for failed commands, and everything below.

	Default: _true_

*stripe* = _"Quiet"_ | _"Full"_ | _"Failures"_ | _"Command"_ | _"None"_

	What the stripes at the left edge look like. They are red for failed commands.
	The color for running ones is described at *accent* in the *[overlay]* table.

	*Quiet*
		A thin, dim stripe for successful commands, in a mix of the background
		with the green and blue of the terminal.
		Running commands have a thin one, which is dimmed too.
	*Full*
		Successful commands have a green stripe as wide as the others.
	*Failures*
		No stripe for successful commands.
	*Command*
		Like _Quiet_, but only next to the command and not its output.
	*None*
		No stripes. Failed commands still have a tint.

	Default: _"Quiet"_

*chips* = _true_ | _false_

	Show the exit status and duration of a command at the right end of its row,
	as far as there is room for them.

	Default: _true_

*pinned_header* = _true_ | _false_

	While the row of a command is scrolled out of view, show the command in a
	header covering the topmost row.

	Default: _true_

*hover_actions* = _true_ | _false_

	Show buttons to copy the output, copy the command and paste the command at
	the prompt while the mouse is on the row of a finished command.

	Default: _true_

*table* = _true_ | _false_

	Show tables in the output of commands, like that of _docker ps_ or _df_, in
	a panel over the output. A click on the name of a column sorts the rows, and
	typing filters them: _status:run_ looks in the columns whose name starts like
	that, _-word_ leaves rows out.

	The panel opens with the _ToggleTablePanel_ action (_Control|Shift|T_ by
	default) for the table below the mouse, or else the last one on the screen.
	With *hover_actions* there also is a button for it on the row of commands
	that printed a table.

	Default: _true_

*context_rows* = _true_ | _false_

	Have the shell leave an empty row above the prompt if the directory, git
	branch, host or environment changed since the last one, and show them there:
	Nix shell or direnv, Kubernetes context, profiles for AWS, OpenStack, Google
	Cloud and Azure, and Python environments. The directory is a link, see
	*[links]*. Kubernetes contexts in _status_bar.warn_contexts_ stand out.

	There are no such rows if *enabled* is _false_. A change of this option
	applies to shells started afterwards.

	Default: _true_

*map* = _"Auto"_ | _"Always"_ | _"Never"_

	Show a map of the scrollback at the right edge, with a mark for
	every command: red if it failed, green if it succeeded, and another
	color while it runs. Where there is no room for a mark each, failed commands win.
	A frame shows which part is on the screen.

	Click a mark to scroll to its command, rest the mouse on it to see which one
	it is, and drag to scroll. While the map is visible, clicks on it do not reach
	the terminal.

	*Auto*
		Visible while scrolled up, and for a moment after scrolling back down
		or after a command failed whose row is out of view.
	*Always*
		Visible whenever there is something to scroll to.
	*Never*
		Not shown.

	Default: _"Auto"_

*map_width* = _<integer>_

	Number of columns the map covers, _1_ or _2_.

	Default: _1_

# LINKS

This section documents the *[links]* table of the configuration file.

Names of existing files and directories in the terminal are links, relative ones
starting from the directory of the command that printed them. This needs the
shell integration.

Shells on other machines need it as well, see _scopes.remote_integration_. Paths in
their output have a dotted underline until it is known that they exist, for which a
second _ssh_ is started when the pointer rests on one. Files from there open in the
applications of this machine, and are uploaded when they are saved. If a file was
changed by somebody else meanwhile, nothing is written before you decide. In
production every upload has to be confirmed, see *PRODUCTION*. Press
_Control|Shift|A_ (_ToggleRemoteNotice_) to answer such questions with the keyboard.

Output of _ssh_, _mosh_, _telnet_ and _exec_ of _docker_, _podman_ and _kubectl_ has
no links if the shell there does not have the integration. If it does not, and is
started by a function or script, that is not recognised.

The output of some commands is understood in particular, also if an alias like
_ll_ stands for them:

- _ls_: names are looked for in the directory that was listed.
- _git_ (_status_, _diff_, _show_, _log_, _stash show_, _ls-files_, _grep_): paths
  are relative to the top of the repository where git prints them that way.
- _grep_, _rg_, _ag_, _ack_: line numbers below the name of a file are links to
  that line.
- _cargo_, _rustc_: paths are relative to the top of the workspace.
- _find_, _fd_, _tree_.
- _kubectl_ (_get_, _describe_): names are links to resources of the cluster, with
  a menu of their own. What changes something is only put at the prompt.

The right mouse button opens the menu of a link. A double click, or a click with
_Control_ held, does the first thing in that menu: _cd_ to a directory, open a
file, or edit it at the line given in the output. On any other text the buttons
do what they always do, and so does a single click. Programs are never opened
that way, their default is to be edited. Commands are only put at the prompt,
press _Enter_ to run them. The exceptions are _cd_ and _ls -l_ for a directory,
and commands that only read a resource of _kubectl_, see _execute_.

URLs and other _hints_ take precedence. If an application captures the mouse,
hold _Shift_ to use links.

*enabled* = _true_ | _false_

	Make paths clickable.

	Default: _true_

*mods* = _"<string>"_

	Modifiers which have to be held for paths to become links, see
	_keyboard.bindings_ for the available values.

	Default: _"None"_

*menu_button* = _"Right"_ | _"Left"_

	Mouse button that opens the menu of a link. With _"Left"_ a single click does.
	Then double clicks and the right button select text on links as well, and if
	_mods_ includes _Control_, clicking always opens the menu.

	Default: _"Right"_

*execute* = _true_ | _false_

	Run _cd_ and _ls -l_ for a directory right away if nothing was typed at the
	prompt yet. That needs the shell integration. In all other cases, and always
	if this is _false_, they are only put at the prompt, like everything else.
	The menu says so.

	Paths below the working directory of the shell are relative to it. For _cd_
	there is also _.._ and _~_, the latter if the shell integration says that it
	is the same directory for the shell.

	Default: _true_

*editor* = _"<string>"_

	Command put at the prompt to edit a file. The path is added to it, and the
	position in the way that editor expects it if Alacritty knows it, as
	_+LINE_ otherwise.

	If it contains _{path}_ it is a template instead, in which _{path}_,
	_{line}_ and _{column}_ are replaced. The path is quoted already, so
	_{path}_ must not be within quotes. Line and column are 1 if the output has
	none.

	Default: _$VISUAL_ or _$EDITOR_ from the environment of Alacritty, otherwise
	_${EDITOR:-vi}_ is left to the shell

*helpers* = _true_ | _false_

	Use what is known about the output of specific commands, see above. If
	this is _false_ all output is read the same way.

	Default: _true_

*hover_card* = _true_ | _false_

	Show a card with the kind, size, modification time, permissions and owner of a
	link while the pointer rests on it. Pressing a key, scrolling or clicking hides
	it until the pointer moves again.

	Default: _true_

*hover_delay* = _<integer>_

	Milliseconds the pointer has to stay on a link before the card shows.

	Default: _350_

*remote* = _true_ | _false_

	Make paths in the output of shells on other machines links.

	Default: _true_

*remote_files* = _true_ | _false_

	Start a second _ssh_ to look at files on other machines, and to open and upload
	them. It takes the same way as the shell with the same keys, never asks for
	anything, and leaves nothing installed. This is only possible for _ssh_, and on
	Linux. Without it links on other machines are not verified.

	Default: _true_

*remote_idle* = _"<duration>"_

	Time without use after which that connection ends, like _"90s"_, _"10m"_ or
	_"1h"_.

	Default: _"10m"_

*remote_max_size* = _"<size>"_

	Largest file that is fetched, like _"500KB"_, _"50MB"_ or _"1GB"_.

	Default: _"50MB"_

*remote_open* = _"<string>"_

	What opens files from other machines. With _"default"_ it is the default
	application for that file. Otherwise it is a command, in which _{file}_ is
	replaced with the local copy, and _{host}_, _{user}_, _{path}_ and _{line}_ with
	where it is from. It is not run by a shell.

	Default: _"default"_

*download_dir* = _"<path>"_

	Directory for downloads from other machines.

	Default: _"~/Downloads"_

*kubectl_names* = [_"<string>"_, ...]

	Commands that are _kubectl_ as well. Aliases reported by the shell integration
	do not have to be listed.

	Default: _["k", "ku", "kubecolor", "oc"]_

*kubectl_marks* = _true_ | _false_

	Mark states that need attention in the output of _kubectl_, and count them next
	to the command.

	Default: _true_

*kubectl_restarts* = _<integer>_

	Restarts of a pod from which on they are marked. _0_ never marks them.

	Default: _5_

*kubectl_live* = _true_ | _false_

	Run _kubectl get_ in the background for the resource the pointer rests on, and
	show what it says in the card. Secrets are never read. After an error the same
	context is not asked for a minute. Programs that _kubectl_ uses to log in may
	open a window.

	Default: _true_

*kubectl_cache* = _<integer>_

	Seconds for which an answer is used before asking again.

	Default: _6_

	Example:
		*[links]*++
editor = _"myeditor --line {line} {path}"_

# COMPLETION

This section documents the *[completion]* table of the configuration file.

While a path is typed at a prompt, a list shows what is in that directory. This needs
the shell integration. It opens for words with a _/_ in them or that start with _~_,
and for the arguments of commands that take files. Names that start with what was
typed come first, then those that were used last.

_Tab_ (_AcceptPath_) types the highlighted entry, _Down_ and _Shift|Tab_ highlight the
next one, and _Up_ the one before. _Enter_ runs what is on the line, unless one of
these keys was pressed: then it types the entry. _Escape_ closes the list until
another word is typed. All other keys go to the shell.

In shells on other machines the list needs the same connection as links, see
_links.remote_files_, and may start it.

*paths* = _true_ | _false_

	Show files and directories while a path is typed. With _false_ no key has another
	meaning than without this feature.

	Default: _true_

*delay* = _<integer>_

	Milliseconds without typing before the list opens.

	Default: _100_

*max_rows* = _<integer>_

	Most rows to show at the same time, from 1 to 50.

	Default: _8_

# STATUS BAR

This section documents the *[status_bar]* table of the configuration file.

The status bar has a row of the window for itself, by which the terminal is
smaller. It shows where the shell is and what it is doing, for which it needs the
shell integration. Without room for everything the less important parts are left
out.

A click on a directory changes to it like the menu of a link does, see
_links.execute_. The right mouse button opens that menu. A click on the result of
the last command scrolls to it, and one on _recording_ opens the history palette.

*enabled* = _true_ | _false_

	Show the status bar. The _ToggleStatusBar_ action does it for one window.

	Default: _true_

*position* = _"Bottom"_ | _"Top"_

	Edge of the window the bar is at. Messages and the search are between it and
	the terminal if it is at the bottom.

	Default: _"Bottom"_

*segments* = [_"<string>"_,]

	Parts that may show. Their order is always the same.

	- _host_: where the shell is, if that is not this machine
	- _directory_: working directory
	- _git_: branch, how many commits it is ahead of and behind its upstream, and
	  number of changed files
	- _environment_: Nix shell or direnv, Kubernetes context and namespace,
	  profiles for AWS, OpenStack, Google Cloud and Azure, and Python
	  environments, if there are any
	- _state_: exit status and duration of the last command, or the command that
	  is running with its time, lines of output, and the time it usually takes
	  if it succeeded in this directory three times before
	- _recording_: whether commands are recorded in the history
	- _clock_: time of day, also needs *clock*

	Default: _["host", "directory", "git", "environment", "state", "recording", "clock"]_

*clock* = _true_ | _false_

	Show the time of day.

	Default: _false_

*git* = _true_ | _false_

	Show the state of the git repository. The _git_ program is run for it when the
	directory changes, after every command, and when the window gets the focus. It
	is stopped if it takes longer than 300 milliseconds, and not started again for
	a while.

	Default: _true_

*notify_after* = _<integer>_

	Send a desktop notification when a command that took at least this many
	seconds finishes while the window is not focused. _0_ sends none, except for
	commands it was asked for with a click in the bar or the _NotifyWhenDone_
	action. This also works while the bar is hidden.

	The notification has the command line without secrets, see
	_history.redact_, its exit status and duration, but no output. It is sent with
	_notify-send_, or _osascript_ on macOS.

	Default: _30_

*warn_contexts* = [_"<string>"_,]

	Names of Kubernetes contexts that are shown in yellow, in the bar as well as
	on the rows of _blocks.context_rows_. In them _\*_ stands for any text and _?_
	for one character, and case does not matter. The namespace is not looked at.
	An empty list warns about none.

	Superseded by *kube_contexts* in *[production]*. A list other than the default
	counts there as well.

	Default: _["\*prod\*", "\*production\*", "\*prd\*", "\*live\*"]_

*host_rules* = [{ pattern = _"<string>"_, label = _"<string>"_, color = _"<string>"_ },]

	Make some hosts stand out. The first rule counts whose _pattern_ matches the
	name of the host or _user@host_. In it _\*_ stands for any text and _?_ for one
	character, and case does not matter. The bar has _color_ behind the name of
	such a host, red without one, and _label_ in front of it.

	Default: _[]_

	Example:
		*[status_bar]*++
host_rules = [++
  { pattern = _"\*prod\*"_, label = _"PROD"_ },++
  { pattern = _"\*.staging.example.org"_, label = _"staging"_, color = _"#d0a040"_ },++
]

# MOUSE

This section documents the *[mouse]* table of the configuration file.

*hide_when_typing* = _true_ | _false_

	When this is _true_, the cursor is temporarily hidden when typing.

	Default: _false_

*bindings* = [{ *<mouse>*, *<mods>*, *<mode>*, *<command>* | *<chars>* | *<action>* },]

	See _keyboard.bindings_ for full documentation on _mods_, _mode_, _command_,
	_chars_, and _action_.

	When an application running within Alacritty captures the mouse, the `Shift`
	modifier can be used to suppress mouse reporting. If no action is found for
	the event, actions for the event without the `Shift` modifier are triggered
	instead.

	*mouse* = _"Middle"_ | _"Left"_ | _"Right"_ | _"Back"_ | _"Forward"_ | _"WheelUp"_ | _"WheelDown"_ | _<integer>_

		Mouse button which needs to be pressed to trigger this binding.

	*action* = *<keyboard.bindings.action>* | _"ExpandSelection"_

		*ExpandSelection*
			Expand the selection to the current mouse cursor location.

	Example:
		*[mouse]*++
bindings = [++
	{ mouse = _"Right"_, mods = _"Control"_, action = _"Paste"_ },++
]

# HINTS

This section documents the *[hints]* table of the configuration file.

Terminal hints can be used to find text or hyperlinks in the visible part of the
terminal and pipe it to other applications.

*alphabet* = _"<string>"_

	Keys used for the hint labels.

	Default: _"jfkdls;ahgurieowpq"_

*enabled* = [{ *<regex>*, *<hyperlinks>*, *<post_processing>*, *<persist>*, *<action>*, *<command>*, *<binding>*, *<mouse>* },]

Array with all available hints.

Each hint must have at least one of _regex_ or _hyperlinks_ and either an
_action_ or a _command_.

	*regex* = _"<string>"_

		Regex each line will be compared against.

	*hyperlinks* = _true_ | _false_

		When this is _true_, all OSC 8 escape sequence hyperlinks will be
		included in the hints.

	*post_processing* = _true_ | _false_

		When this is _true_, heuristics will be used to shorten the match if
		there are characters likely not to be part of the hint (e.g. a trailing
		_._). This is most useful for URIs and applies only to _regex_ matches.

	*persist* = _true_ | _false_

		When this is _true_, hints remain persistent after selection.

	*action* = _"Copy"_ | _"Paste"_ | _"Select"_ | _"MoveViModeCursor"_

		*Copy*
			Copy the hint's text to the clipboard.
		*Paste*
			Paste the hint's text to the terminal or search.
		*Select*
			Select the hint's text.
		*MoveViModeCursor*
			Move the vi mode cursor to the beginning of the hint.

	*command* = _"<string>"_ | { program = _"<string>"_, args = [_"<string>"_,] }

		Command which will be executed when the hint is clicked or selected with
		the _binding_.

		The hint's text is always attached as the last argument.

	*binding* = { key = _"<string>"_, mods = _"<string>"_, mode = _"<string>"_ }

		See _keyboard.bindings_ for documentation on available values.

		This controls which key binding is used to start the keyboard hint
		selection process.

	*mouse* = { mods = _"<string>"_, enabled = _true_ | _false_ }

		See _keyboard.bindings_ for documentation on available _mods_.

		The _enabled_ field controls if the hint should be underlined when
		hovering over the hint text with all _mods_ pressed.

	Default:
		*[[hints.enabled]]*++
command         = _"xdg-open"_ # On Linux/BSD++
# command       = _"open"_ # On macOS++
# command       = { program = _"cmd"_, args = [ _"/c"_, _"start"_, _""_ ] } # On Windows++
hyperlinks      = _true_++
post_processing = _true_++
persist         = _false_++
mouse.enabled   = _true_++
binding         = { key = _"O"_, mods = _"Control|Shift"_ }++
regex           =
_"(ipfs:|ipns:|magnet:|mailto:|gemini://|_gopher://|https://|http://|news:|file:|_git://|ssh:|ftp://)[^\\u0000-\\u001F\\u007F-\\u009F<>\\"\\\\s{-}\\\\^⟨⟩`\\\\\\\\]+"_

	The following binding copies git hashes to the clipboard when pressing
	_"Control"_ + _"Shift"_ + _"H"_, without making them clickable with the
	mouse or vi mode cursor (like the default URL hint).

	Example:
		*[[hints.enabled]]*++
action        = _"Copy"_++
mouse.enabled = _false_++
binding       = { key = _"H"_, mods = _"Control|Shift"_ }++
regex         = _"[a-f0-9]{40}|[a-f0-9]{7,8}"_

# KEYBOARD

This section documents the *[keyboard]* table of the configuration file.

*bindings* = [{ *<key>*, *<mods>*, *<mode>*, *<command>* | *<chars>* | *<action>* },]

	To unset a default binding, you can use the action _"ReceiveChar"_ to remove
	it or _"None"_ to inhibit any action.

	Multiple keybindings can be triggered by a single key press and will be
	executed in the order they are defined in.

	*key* = _"<string>"_

		The regular keys like _"A"_, _"0"_, and _"Я"_ can be mapped directly
		without any special syntax. Full list of named keys like _"F1"_ and the
		syntax for dead keys can be found here:

		_https://docs.rs/winit/latest/winit/keyboard/enum.NamedKey.html_++
_https://docs.rs/winit/latest/winit/keyboard/enum.Key.html#variant.Dead_

		Numpad keys are prefixed by _Numpad_: _"NumpadEnter"_ | _"NumpadAdd"_ |
		_"NumpadComma"_ | _"NumpadDecimal"_ | _"NumpadDivide"_ | _"NumpadEquals"_ |
		_"NumpadSubtract"_ | _"NumpadMultiply"_ | _"Numpad[0-9]"_.

		The _key_ field also supports using scancodes, which are specified as a
		decimal number.

	*mods* = _"Command"_ | _"Control"_ | _"Option"_ | _"Super"_ | _"Shift"_ | _"Alt"_

		Multiple modifiers can be combined using _|_, like this: _"Control |
		Shift"_.

	*mode* = _"AppCursor"_ | _"AppKeypad"_ | _"Search"_ | _"Alt"_ | _"Vi"_

		This defines a terminal mode which must be active for this binding to
		have an effect.

		Prepending _~_ to a mode will require the mode to *not* = be active for
		the binding to take effect.

		Multiple modes can be combined using _|_, like this: _"~Vi|Search"_.

	*command* = _"<string>"_ | { program = _"<string>"_, args = [_"<string>"_,] }

		Fork and execute the specified command.

	*chars* = _"<string>"_

		Writes the specified string to the terminal.

	*action*

		*ReceiveChar*
			Allow receiving char input.
		*None*
			No action.
		*Paste*
			Paste contents of system clipboard.
		*Copy*
			Store current selection into clipboard.
		*IncreaseFontSize*
			Increase font size.
		*DecreaseFontSize*
			Decrease font size.
		*ResetFontSize*
			Reset font size to the config value.
		*ScrollPageUp*
			Scroll exactly one page up.
		*ScrollPageDown*
			Scroll exactly one page down.
		*ScrollHalfPageUp*
			Scroll half a page up.
		*ScrollHalfPageDown*
			Scroll half a page down.
		*ScrollLineUp*
			Scroll one line up.
		*ScrollLineDown*
			Scroll one line down.
		*ScrollToTop*
			Scroll all the way to the top.
		*ScrollToBottom*
			Scroll all the way to the bottom.
		*ClearHistory*
			Clear the display buffer(s) to remove history.
		*Hide*
			Hide the Alacritty window.
		*Minimize*
			Minimize the Alacritty window.
		*Quit*
			Quit Alacritty.
		*ClearLogNotice*
			Clear warning and error notices.
		*SpawnNewInstance*
			Spawn a new instance of Alacritty.
		*CreateNewWindow*
			Create a new Alacritty window.
		*ToggleFullscreen*
			Toggle fullscreen.
		*ToggleMaximized*
			Toggle maximized.
		*ClearSelection*
			Clear active selection.
		*ToggleViMode*
			Toggle vi mode.
		*SearchForward*
			Start a forward buffer search.
		*SearchBackward*
			Start a backward buffer search.
		*PreviousPrompt*
			Scroll the previous shell prompt to the top of the window. Needs
			the shell integration, like the next four.
		*NextPrompt*
			Scroll the next shell prompt to the top of the window.
		*PreviousFailedCommand*
			Scroll the previous command that failed to the top of the window.
			Shows the map of commands for a moment, see *BLOCKS*.
		*NextFailedCommand*
			Scroll the next command that failed to the top of the window.
		*CopyLastCommandOutput*
			Copy the output of the last finished command to the clipboard.
		*ToggleHistorySearch*
			Open or close the history palette, see *HISTORY*.
		*ToggleTablePanel*
			Open or close the panel with the table a command printed, see
			*BLOCKS*.
		*ToggleStatusBar*
			Show or hide the status bar, see *STATUS BAR*.
		*ToggleRemoteNotice*
			Answer a question about a file from another machine with the
			keyboard, or stop doing that, see *LINKS*.
		*AcceptPath*
			Type the highlighted entry of the list of paths, see *COMPLETION*.
			While there is no list the key does what it does without this
			binding.
		*NotifyWhenDone*
			Send a notification when the running command finishes, or do not
			after all.
		*ToggleOverlayDemo*
			Toggle the overlay demo, see _debug.overlay_demo_.

		_Vi mode actions:_

		*Up*
			Move up.
		*Down*
			Move down.
		*Left*
			Move left.
		*Right*
			Move right.
		*First*
			First column, or beginning of the line when already at the first column.
		*Last*
			Last column, or beginning of the line when already at the last column.
		*FirstOccupied*
			First non-empty cell in this terminal row, or first non-empty cell
			of the line when already at the first cell of the row.
		*High*
			Move to top of screen.
		*Middle*
			Move to center of screen.
		*Low*
			Move to bottom of screen.
		*SemanticLeft*
			Move to start of semantically separated word.
		*SemanticRight*
			Move to start of next semantically separated word.
		*SemanticLeftEnd*
			Move to end of previous semantically separated word.
		*SemanticRightEnd*
			Move to end of semantically separated word.
		*WordLeft*
			Move to start of whitespace separated word.
		*WordRight*
			Move to start of next whitespace separated word.
		*WordLeftEnd*
			Move to end of previous whitespace separated word.
		*WordRightEnd*
			Move to end of whitespace separated word.
		*Bracket*
			Move to opposing bracket.
		*ParagraphUp*
			Move above the current paragraph.
		*ParagraphDown*
			Move below the current paragraph.
		*ToggleNormalSelection*
			Toggle normal vi selection.
		*ToggleLineSelection*
			Toggle line vi selection.
		*ToggleBlockSelection*
			Toggle block vi selection.
		*ToggleSemanticSelection*
			Toggle semantic vi selection.
		*SearchNext*
			Jump to the beginning of the next match.
		*SearchPrevious*
			Jump to the beginning of the previous match.
		*SearchStart*
			Jump to the next start of a match to the left of the origin.
		*SearchEnd*
			Jump to the next end of a match to the right of the origin.
		*Open*
			Launch the URL below the vi mode cursor.
		*CenterAroundViCursor*
			Centers the screen around the vi mode cursor.
		*InlineSearchForward*
			Search forward within the current line.
		*InlineSearchBackward*
			Search backward within the current line.
		*InlineSearchForwardShort*
			Search forward within the current line, stopping just short of the character.
		*InlineSearchBackwardShort*
			Search backward within the current line, stopping just short of the character.
		*InlineSearchNext*
			Jump to the next inline search match.
		*InlineSearchPrevious*
			Jump to the previous inline search match.
		*SemanticSearchForward*
			Search forward for selection or word under the cursor.
		*SemanticSearchBackward*
			Search backward for selection or word under the cursor.

		_Search actions:_

		*SearchFocusNext*
			Move the focus to the next search match.
		*SearchFocusPrevious*
			Move the focus to the previous search match.
		*SearchConfirm*
			Confirm the active search.
		*SearchCancel*
			Cancel the active search.
		*SearchClear*
			Reset the search regex.
		*SearchDeleteWord*
			Delete the last word in the search regex.
		*SearchHistoryPrevious*
			Go to the previous regex in the search history.
		*SearchHistoryNext*
			Go to the next regex in the search history.

		_macOS exclusive:_

		*ToggleSimpleFullscreen*
			Enter fullscreen without occupying another space.
		*HideOtherApplications*
			Hide all windows other than Alacritty.
		*CreateNewTab*
			Create new window in a tab.
		*SelectNextTab*
			Select next tab.
		*SelectPreviousTab*
			Select previous tab.
		*SelectTab1*
			Select the first tab.
		*SelectTab2*
			Select the second tab.
		*SelectTab3*
			Select the third tab.
		*SelectTab4*
			Select the fourth tab.
		*SelectTab5*
			Select the fifth tab.
		*SelectTab6*
			Select the sixth tab.
		*SelectTab7*
			Select the seventh tab.
		*SelectTab8*
			Select the eighth tab.
		*SelectTab9*
			Select the ninth tab.
		*SelectLastTab*
			Select the last tab.

		_Linux/BSD exclusive:_

		*CopySelection*
			Copy from the selection buffer.
		*PasteSelection*
			Paste from the selection buffer.

Default: See *alacritty-bindings*(5)

Example:
	*[keyboard]*++
bindings = [++
	{ key = _"N"_, mods = _"Control|Shift"_, action = _"CreateNewWindow"_ },++
	{ key = _"L"_, mods = _"Control|Shift"_, chars = _"l"_ },++
]


# DEBUG

This section documents the *[debug]* table of the configuration file.

Debug options are meant to help troubleshoot issues with Alacritty. These can
change or be removed entirely without warning, so their stability shouldn't be
relied upon.

*render_timer* = _true_ | _false_

	Display the time it takes to draw each frame.

	Default: _false_

*persistent_logging* = _true_ | _false_

	Keep the log file after quitting Alacritty.

	Default: _false_

*log_level* = _"Off"_ | _"Error"_ | _"Warn"_ | _"Info"_ | _"Debug"_ | _"Trace"_

	Default: _"Warn"_

	To add extra libraries to logging _ALACRITTY_EXTRA_LOG_TARGETS_ variable
	can be used.

	Example:
		_ALACRITTY_EXTRA_LOG_TARGETS="winit;vte" alacritty -vvv_

*renderer* = _"glsl3"_ | _"gles2"_ | _"gles2pure"_ | _"None"_

	Force use of a specific renderer, _"None"_ will use the highest available
	one.

	Default: _"None"_

*print_events* = _true_ | _false_

	Log all received window events.

	Default: _false_

*highlight_damage* = _true_ | _false_

	Highlight window damage information.

	Default: _false_

*prefer_egl* = _true_ | _false_

	Use EGL as display API if the current platform allows it. Note that
	transparency may not work with EGL on Linux/BSD.

	Default: _false_

*overlay_demo* = _true_ | _false_

	Enable the Claritty overlay demo layer, shown and hidden with the
	_ToggleOverlayDemo_ action.

	Default: _false_

*full_overlay_damage* = _true_ | _false_

	Tell the compositor that the whole window changed in every frame, instead of
	only what the terminal and the Claritty overlay changed. If this removes
	leftovers from the screen, please report a bug.

	Default: _false_

# SEE ALSO

*alacritty*(1), *alacritty-msg*(1), *alacritty-bindings*(5), *alacritty-escapes*(7)

# BUGS

Found a bug? Please report it at _https://github.com/alacritty/alacritty/issues_.

# MAINTAINERS

- Christian Duerr <contact@christianduerr.com>
- Kirill Chibisov <contact@kchibisov.com>
