# Claritty shell integration for fish.
#
# Reports prompts, commands, exit statuses and the working directory to the terminal with
# OSC 133 and OSC 7. Claritty loads this file automatically for the fish it starts. To use it
# elsewhere (on a remote host over ssh, inside tmux), source it from config.fish:
#
#     test -r ~/.claritty.fish; and source ~/.claritty.fish
#
# Loading it more than once is harmless. Set CLARITTY_SHELL_INTEGRATION=0 to disable it.
#
# fish 4 sends most of these marks itself; this file then only adds what it leaves out.

if status is-interactive; and test "$TERM" != dumb; and test "$CLARITTY_SHELL_INTEGRATION" != 0; and not set -q __claritty_loaded
    set -g __claritty_loaded 1

    # 0: no prompt shown yet, 1: at the prompt, 2: a command is running, 3: it finished.
    set -g __claritty_state 0

    # full:   fish 3 sends nothing, report everything here. Also fish 4 with prompt marking
    #         turned off (`set -Ua fish_features no-mark-prompt`).
    # b:      fish 4.0 to 4.2 send OSC 7 and 133 A, C and D, but no B.
    # native: fish 4.3 and later send all of it.
    # In every mode this file adds the D that fish leaves out when the prompt is redrawn
    # without a command having run.
    set -g __claritty_mode full
    set -l __claritty_version (string replace -r '^(\d+)\.(\d+).*$' '$1 $2' -- $version | string split ' ')
    if test (count $__claritty_version) -eq 2; and test "$__claritty_version[1]" -ge 4
        status test-feature mark-prompt 2>/dev/null
        if test $status -eq 1
            # Known and turned off.
        else if test "$__claritty_version[1]" -eq 4; and test "$__claritty_version[2]" -lt 3
            set -g __claritty_mode b
        else
            set -g __claritty_mode native
        end
    end

    function __claritty_report_cwd
        printf '\e]7;file://%s%s\a' $hostname (string escape --style=url -- $PWD)
    end

    if test $__claritty_mode = full
        function __claritty_cwd_changed --on-variable PWD
            __claritty_report_cwd
        end
    end

    function __claritty_preexec --on-event fish_preexec
        set -g __claritty_state 2
        if test $__claritty_mode = full
            printf '\e]133;C;cmdline_url=%s\a' (string escape --style=url -- $argv[1])
        end
    end

    function __claritty_postexec --on-event fish_postexec
        set -l ret $status
        if test $__claritty_mode = full
            printf '\e]133;D;%s\a' $ret
        end
        set -g __claritty_state 3
    end

    # Wrap fish_prompt to add the end-of-prompt mark. Prompt themes define fish_prompt after
    # this file ran, so the wrapper is put back whenever fish_prompt was replaced.
    function __claritty_wrap_prompt
        functions --erase __claritty_user_prompt
        functions --copy fish_prompt __claritty_user_prompt
        function fish_prompt
            __claritty_user_prompt
            printf '\e]133;B\a'
        end
    end

    function __claritty_prompt_start --on-event fish_prompt
        if test $__claritty_state = 1
            # The prompt is redrawn without a command having run (empty line, Ctrl+C).
            printf '\e]133;D\a'
        end
        set -g __claritty_state 1
        if test $__claritty_mode = full
            __claritty_report_cwd
            printf '\e]133;A\a'
        end
        if test $__claritty_mode != native
            and not functions fish_prompt | string match -q '*__claritty_user_prompt*'
            __claritty_wrap_prompt
        end
    end
end
