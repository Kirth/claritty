# The stripes of successful, failed and running commands in every mode, changed while the terminal runs.
# With the background, green and blue of Claritty's own palette, as the quiet color comes from these.
#@option colors.primary.background="#141a24"
#@option colors.normal.green="#86c47e"
#@option colors.normal.blue="#7fb0f0"
# No timer that changes while shots are taken.
#@option blocks.chips=false
. "$HERE/blocks-lib.sh"
. "$HERE/map-lib.sh"
blocks_start

run_in_term "ls -l"
run_in_term "ls missing"
run_in_term "cat README.md"
start_in_term "echo wait''ing; sleep 300"
wait_for_text waiting

shot default                           # 01
for mode in Full Failures Command None Quiet; do
  msg_config "blocks.stripe=\"$mode\""
  shot "${mode,,}"                     # 02 to 06
done
same 01-default 06-quiet
for mode in 02-full 03-failures 04-command 05-none; do
  differ 01-default "$mode"
done

# The header of a command whose row is out of view has a stripe as well.
key ctrl+c
wait_for_prompt
run_in_term "seq 60"
mouse_move_cell 50 15
scroll 2
shot header                            # 07
