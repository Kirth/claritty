# Keyboard-driven UI: search (Ctrl+Shift+F) and vi mode (Ctrl+Shift+Space).
run_in_term "seq -f 'line %03g' 1 60"
key ctrl+shift+f
type_text 'line 04'
shot search-typed
key Return
shot search-next
key Escape
shot search-closed
key ctrl+shift+space
key k k k b
shot vi-mode
key v e
shot vi-selection
key Escape ctrl+shift+space
shot vi-closed
