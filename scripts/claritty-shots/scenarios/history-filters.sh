# Chips and their menus, `time:` and `branch:`, and the cheat sheet of the history palette.
#@size 110x34
#@colors default
#@option debug.log_level="Debug"
. "$HERE/look-lib.sh"
look_setup
run_in_term 'cd ~/Work'
look_history
run_in_term 'clear'

# commands_are COMMAND...: what the palette lists, newest first.
palette_ids() {
  grep -a 'History palette: .* results, note' "$STATE/alacritty.log" | tail -n1 \
    | sed 's/.*\[\(.*\)\].*/\1/; s/,//g'
}
_palette_shows() { [ "$(palette_ids)" = "$1" ]; }
# searches QUERY: the list is what the CLI finds for this.
searches() {
  local args=() ids
  case $1 in *dir:*) ;; *) args=(--here) ;; esac
  ids=$(cd "$HOME_DIR/Work" && claritty_history --json --limit 90 "${args[@]}" -- "$1" | jq -r .id | xargs)
  wait_until "the rows of $1" _palette_shows "$ids"
  sleep_ms 200
  [ "$(palette_ids)" = "$ids" ] || fail "other rows than those of $1"
}

key ctrl+shift+r
type_text 'git'
searches 'git'
shot open                              # 01

# What is typed shows in the chips.
type_text ' branch:feat/* time:7d'
searches 'git branch:feat/* time:7d'
shot typed                             # 02
key ctrl+a BackSpace
type_text 'git time:today'
searches 'git time:today'
type_text ' -time:5m'
searches 'git time:today -time:5m'
shot typed-not                         # 03
key ctrl+a BackSpace
type_text 'git time:2026-01-02..2026-01-01'
sleep_ms 300
shot typed-wrong                       # 04

# A menu by keyboard, and what it writes.
key ctrl+a BackSpace
type_text 'git'
searches 'git'
key ctrl+f
shot menu-dir                          # 05
key Up Return
searches 'git dir:=.'
shot dir-here                          # 06
key ctrl+f
key Right
shot menu-exit                         # 07
key Down
key Return
sleep_ms 300
shot exit-chosen                       # 08
key ctrl+f Right Right
shot menu-branch                       # 09
key Right
shot menu-time                         # 10
key Escape
shot menu-closed                       # 11
differ 10-menu-time 11-menu-closed

# The same by mouse.
key ctrl+a BackSpace
type_text 'dir:*'
searches 'dir:*'
click_cell 36 4
sleep_ms 200
shot clicked                           # 12
key Escape
# Typing closes a menu and goes on with the text.
key ctrl+f
type_text ' make'
searches 'dir:* make'
shot typed-in-menu                     # 13

key F1
shot cheat-sheet                       # 14
key Next
shot cheat-sheet-below                 # 15
key F1
shot cheat-sheet-closed                # 16
same 13-typed-in-menu 16-cheat-sheet-closed
key F1 Escape
shot cheat-sheet-escaped               # 17
same 13-typed-in-menu 17-cheat-sheet-escaped
key Escape
