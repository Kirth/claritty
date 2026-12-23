# Overlay demo layer: opening and closing leaves the terminal untouched, and
# input reaches the overlay or the shell, never both.
#@option debug.overlay_demo=true
#@option debug.log_level="Info"
#@option keyboard.bindings=[{key="F12",mods="Control|Shift",action="ToggleOverlayDemo"}]

same() {
  "$HERE/compare" "$OUT_DIR/$1.png" "$OUT_DIR/$2.png" || fail "$1 and $2 differ"
}

# Centre of the demo's Send button, which it logs whenever it moves.
send_button() {
  local pos
  pos=$(grep -ao 'send button at [0-9]*,[0-9]*' "$STATE/alacritty.log" | tail -1)
  pos=${pos##* }
  [ -n "$pos" ] || fail "the demo did not log its button"
  echo "$(( WIN_X + ${pos%,*} )) $(( WIN_Y + ${pos#*,} ))"
}

run_in_term "clear"
shot plain                             # 01
key ctrl+shift+F12
shot open                              # 02
key Escape
shot closed                            # 03
same 01-plain 03-closed

# A click on Send, with the pointer placed before the overlay opened.
xy=$(send_button) || exit 1
be_mouse_move $xy
key ctrl+shift+F12
shot reopened                          # 04
type_text "echo sent"
be_button_down 1
be_button_up 1
shot sent                              # 05
key Escape
shot sent-closed                       # 06
key ctrl+u
type_text "echo sent"
shot typed                             # 07
same 06-sent-closed 07-typed
key ctrl+u

# Tab moves to the button, Enter presses it, and the shell sees neither.
key ctrl+shift+F12 Tab
shot tab                               # 08
key Return
shot tab-enter                         # 09
key Escape
shot tab-closed                        # 10
same 07-typed 10-tab-closed
