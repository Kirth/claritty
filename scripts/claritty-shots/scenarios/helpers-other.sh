# Output that is not from a local `ls` is read by the default helper, or not at all.
. "$HERE/links.sh"
links_setup
printf 'other\n' > "$demo/src/README.md"
run_in_term 'clear'

# Only `ls` lists a directory. Everything else is relative to where it ran.
run_in_term 'echo README.md src/main.rs:2'
hover 60 20
shot none                              # 01
hover 3 1
shot generic                           # 02
differ 01-none 02-generic
insert_link 3 1
pasted "$demo/README.md"
key ctrl+c
wait_for_prompt

# What `ls` prints in a pipeline is not in columns, which is not understood: names are looked for in
# the working directory.
run_in_term 'clear'
run_in_term 'ls src | cat'
hover 60 20
shot pipeline-none                     # 03
hover 3 2
shot pipeline-elsewhere                # 04
same 03-pipeline-none 04-pipeline-elsewhere

# Over there, also behind an alias.
run_in_term 'ssh() { command ls README.md; }'
run_in_term "alias web='ssh web'; clear"
run_in_term 'ssh web ls'
run_in_term 'web ls'
hover 60 20
shot remote-none                       # 05
hover 3 1
shot remote                            # 06
same 05-remote-none 06-remote
hover 3 3
shot remote-alias                      # 07
same 05-remote-none 07-remote-alias
