# A prompt, colored `ls -l` output and the basic SGR attributes.
run_in_term 'ls -l --time-style=long-iso'
run_in_term "printf '\\e[31mred \\e[32mgreen \\e[1;34mbold blue\\e[0m \\e[7minverse\\e[0m \\e[4munderline\\e[0m \\e[3mitalic\\e[0m\\n'"
shot ls
