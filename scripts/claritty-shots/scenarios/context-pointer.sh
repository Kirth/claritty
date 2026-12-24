# What the pointer does on a context row: the chip with the directory is a link, nothing else is.
#@option prompt.managed=true
#@option blocks.context_rows=true
. "$HERE/context.sh"
context_files
run 'cd ~/other/src'
run 'cd ~/demo'
run 'clear'
run 'ls docs'
run 'cd ~/other'
run 'true'
wait_for_input

# Rows: 0 context, 1 `ls docs`, 2 output, 3 `cd`, 4 context, 5 `true`, 6 prompt.
hover 90 20
shot none                                # 01
hover 20 4
shot branch                              # 02
same 01-none 02-branch
hover 3 4
shot directory                           # 03
differ 01-none 03-directory
open_menu 3 4
shot menu                                # 04
key Escape

# A double click changes to the directory of the row.
PROMPTS_SEEN=$(prompt_count)
double_click_link 3 0
ran "cd ~/'demo'"
cwd_is "$demo"

# Copied text has an empty line where the chips are.
run 'clear'
run 'ls docs'
run 'cd ~/other'
wait_for_input
drag_cells 0 1 20 5
shot selection                           # 05
key ctrl+shift+c
sleep_ms 200
type_text "cat > ~/pasted <<'EOF'"
key Return
key ctrl+shift+v
sleep_ms 300
key Return
type_text 'EOF'
PROMPTS_SEEN=$(prompt_count)
key Return
wait_for_prompt
printf '❯ ls docs\nnotes.txt\n❯ cd ~/other\n\n❯\n' > "$STATE/expected"
sed 's/ *$//' "$HOME_DIR/pasted" | cmp - "$STATE/expected" || fail "copied: $(cat -A "$HOME_DIR/pasted")"
