# Context rows without much space, while resizing, and at the edges of the viewport.
#@size 46x20
#@option prompt.managed=true
#@option blocks.context_rows=true
. "$HERE/context.sh"
context_files
mkdir -p "$demo/a directory with a long name/and another one"
run 'cd ~/demo'
run 'clear'
run 'cd "a directory with a long name/and another one"'
run 'export AWS_PROFILE=staging KUBECONFIG=~/prod.yaml'
run 'echo a command long enough that it does not fit on a single line here'
wait_for_input
shot narrow                              # 01
resize 30 20
sleep_ms 300
shot narrower                            # 02
resize 90 20
sleep_ms 300
shot wide                                # 03
resize 46 20
sleep_ms 300
shot narrow-again                        # 04
resize 46 8
sleep_ms 300
shot low                                 # 05
resize 46 20
run 'clear'
run 'export HOSTNAME=elsewhere'
shot host                                # 06
