# Clicks right after the pointer moved, before anything can be known about the text there: links
# react, and on other text the terminal does what it always does.
. "$HERE/links.sh"
links_setup
for i in 1 2 3 4 5 6 7 8; do mkdir -p "$demo/quick$i"; done

# Every directory is looked up for the first time.
for i in 1 2 3 4 5 6 7 8; do
  run_in_term "clear; cd '$demo'"
  run_in_term 'echo; echo; ls -d quick*'
  mouse_move_cell 90 20
  sleep_ms 450
  PROMPTS_SEEN=$(prompt_count)
  double_click_cell $(( (i - 1) * 8 + 2 )) 3
  wait_for_prompt
  cwd_is "$demo/quick$i"
done

run_in_term "clear; cd '$demo'"
run_in_term 'echo; echo; ls -d quick*'
mouse_move_cell 90 20
sleep_ms 450
right_click_cell 10 3
shot menu                              # 01
key Escape
nothing_ran

# Words that are no paths, and one that looks like it. The third click selects the line.
run_in_term 'clear; echo; echo "some words, none/such.txt"'
mouse_move_cell 90 20
sleep_ms 450
double_click_cell 1 1
shot word                              # 02
click_cell 90 20
sleep_ms 450
double_click_cell 15 1
shot path                              # 03
click_cell 90 20
sleep_ms 450
double_click_cell 15 1
be_button_down 1; be_button_up 1
shot line                              # 04
differ 02-word 03-path
differ 03-path 04-line

# The same after waiting for the answer.
click_cell 90 20
hover 1 1
double_click_cell 1 1
shot word-slow                         # 05
same 02-word 05-word-slow
click_cell 90 20
hover 15 1
double_click_cell 15 1
shot path-slow                         # 06
same 03-path 06-path-slow
click_cell 90 20
hover 15 1
double_click_cell 15 1
be_button_down 1; be_button_up 1
shot line-slow                         # 07
same 04-line 07-line-slow
nothing_ran
