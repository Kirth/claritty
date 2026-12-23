# Names in the output of `ls -l` are underlined under the pointer, and only existing ones.
. "$HERE/links.sh"
links_setup
LS='ls -lgo --time-style=long-iso'
run_in_term "$LS"
hover 90 20
shot none                              # 01
find_output README.md "$LS"
hover $((COL + 2)) "$ROW"
shot file                              # 02
find_output docs "$LS"
hover $((COL + 1)) "$ROW"
shot directory                         # 03
differ 01-none 02-file
differ 01-none 03-directory

# A resting pointer draws nothing: a software rendered frame takes several ticks.
ticks() { awk '{ print $14 + $15 }' "/proc/$ALACRITTY_PID/stat"; }
before=$(ticks); sleep_ms 2000; after=$(ticks)
log "$((after - before)) ticks of CPU time in 2s"
[ $((after - before)) -le 3 ] || fail 'redraws while idle'

# The size is not a file.
hover $((COL - 12)) "$ROW"
shot not-a-file                        # 04
same 01-none 04-not-a-file

# The directory of the command counts, not the current one.
run_in_term 'cd /'
find_output README.md "$LS"
hover $((COL + 2)) "$ROW"
shot after-cd                          # 05
click_link $((COL + 2)) "$ROW"
shot after-cd-menu                     # 06
