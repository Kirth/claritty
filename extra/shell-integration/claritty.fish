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

    # Print a dummy line and what the function $argv[1] from the file $argv[2] stands for, if it is
    # one of those for ls that come with fish.
    function __claritty_builtin_alias
        set -l file functions/$argv[1].fish
        contains -- "$argv[2]" embedded:$file "$__fish_data_dir/$file"; or return 1
        switch $argv[1]
            case ls
                # These are set when it runs for the first time.
                set -q __fish_ls_command; and test "$__fish_ls_command" != ls; and return 1
                set -l indicators -F
                set -q __fish_ls_indicators_opt; and set indicators $__fish_ls_indicators_opt
                printf '%s\n' ls (string join ' ' -- ls $indicators)
            case ll
                printf '%s\n' ll 'ls -lh'
            case la
                printf '%s\n' la 'ls -lAh'
            case '*'
                return 1
        end
    end

    # Print what the first word of $argv[1] is an alias for, if it is one. Aliases at the start
    # of the result are replaced as well. fish turns aliases into functions and only keeps their
    # definition in the description. The functions for ls that come with fish count as aliases.
    function __claritty_alias
        set -l text (string split \n -- $argv[1])[1]
        set -l seen
        set -l result
        for i in 1 2 3 4 5 6 7 8
            set -l parts (string match -r '^\s*([A-Za-z0-9_.+:%,][A-Za-z0-9_.+:%,-]*)((?:[\s;|&<>()].*)?)$' -- $text)
            or break
            set -l name $parts[2]
            contains -- $name $seen; and break
            functions -q $name; or break
            set -l details (functions --details --verbose $name)
            set -l pattern '^alias '(string escape --style=regex -- $name)'[= ](.+)$'
            set -l definition (string match -r -- $pattern $details[5])
            or set definition (__claritty_builtin_alias $name $details[1])
            or break
            if set -q result[1]
                set text "$definition[2]$parts[3]"
            else
                set text $definition[2]
            end
            test (string length -- $text) -le 1024; or break
            set -a seen $name
            set result $text
        end
        set -q result[1]; and printf '%s\n' $result
    end

    function __claritty_preexec --on-event fish_preexec
        set -g __claritty_state 2
        if test $__claritty_mode = full
            printf '\e]133;C;cmdline_url=%s' (string escape --style=url -- $argv[1])
            set -l expansion (__claritty_alias $argv[1])
            and printf ';alias_url=%s' (string escape --style=url -- $expansion)
            printf '\a'
        else
            # fish sent the C right before this event. Sending another would start a new command.
            set -l expansion (__claritty_alias $argv[1])
            and printf '\e]133;E;alias_url=%s\a' (string escape --style=url -- $expansion)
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
            __claritty_user_prompt $argv
            printf '\e]133;B\a'
        end
    end

    # The same for fish_right_prompt, if there is one. fish draws it after the input started, the
    # marks around it tell it from input.
    function __claritty_wrap_right_prompt
        functions --erase __claritty_user_right_prompt
        functions --copy fish_right_prompt __claritty_user_right_prompt
        function fish_right_prompt
            # Printing the mark first would hide $status from the prompt. fish joins the lines too.
            set -l text (__claritty_user_right_prompt $argv)
            printf '\e]133;P;k=r\a%s\e]133;P;k=r;end\a' (string join '' -- $text)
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
        if functions -q fish_right_prompt
            and not functions fish_right_prompt | string match -q '*__claritty_user_right_prompt*'
            __claritty_wrap_right_prompt
        end
    end
end
