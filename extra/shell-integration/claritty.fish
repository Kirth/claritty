# Claritty shell integration for fish.
#
# Reports prompts, commands, exit statuses, the working directory, the git branch and a few facts
# about the environment to the terminal with OSC 133 and OSC 7. If Claritty asks for it through the
# environment (CLARITTY_PROMPT, CLARITTY_CONTEXT_ROWS), it also replaces the prompt with a single
# character and prints an empty row for the terminal to show the context on. Claritty loads this file automatically for the fish it starts. To use it
# elsewhere (on a remote host over ssh, inside tmux), source it from config.fish:
#
#     test -r ~/.claritty.fish; and source ~/.claritty.fish
#
# Loading it more than once is harmless. Set CLARITTY_SHELL_INTEGRATION=0 to disable it, and
# CLARITTY_PROMPT=0, at any time, to keep your own prompt.
#
# Nothing here starts a process at a prompt.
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

    # Whether the prompt has a context row, and what the last one was about.
    set -g __claritty_row 0
    set -g __claritty_context
    # Facts about the environment: as they are, and encoded.
    set -g __claritty_facts
    set -g __claritty_report
    set -g __claritty_kube_text
    set -g __claritty_kube_key
    set -g __claritty_kube_context
    set -g __claritty_kube_namespace

    # The managed prompt is in use.
    set -g __claritty_managed 0
    # Functions that draw the parts of the prompt. Calling them through a variable leaves $status and
    # $pipestatus as they are for prompts that show them.
    set -g __claritty_draw __claritty_user_prompt
    set -g __claritty_draw_right __claritty_user_right_prompt
    set -g __claritty_draw_mode __claritty_user_mode_prompt

    # Print the first line of a small regular file.
    function __claritty_read_line
        test -f $argv[1] -a -r $argv[1]; or return 1
        set -l fish_read_limit 4096
        set -l line
        read line <$argv[1]; and printf '%s\n' $line
    end

    # Print the git branch of the working directory, or the short hash of a detached HEAD. Reads at
    # most two small files, so there is no point in remembering anything.
    function __claritty_branch
        set -l dir $PWD
        test $dir = /; and set dir ''
        for i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31 32
            if test -e $dir/.git
                set -l git $dir/.git
                # Worktrees and submodules have a file there.
                if test -f $git
                    set git (__claritty_read_line $git | string replace -rf '^gitdir: ' '')
                    string match -q '/*' -- $git; or set git $dir/$git
                end
                if set -l head (__claritty_read_line $git/HEAD)
                    switch $head
                        case 'ref: refs/heads/.invalid'
                            # What git leaves there when the references are stored in another way.
                        case 'ref: refs/heads/*'
                            string sub --start 17 -- $head
                        case 'ref: refs/*'
                            string sub --start 11 -- $head
                        case '*'
                            string match -r '^[0-9a-f]{7}(?=[0-9a-f]{33,}$)' -- $head
                    end
                    return
                end
            end
            test -n "$dir"; or return
            set dir (string replace -r '/[^/]*$' '' -- $dir)
        end
    end

    # Find the current Kubernetes context and its namespace. The files are only parsed again when
    # they changed. This understands what kubectl writes, not all of YAML.
    function __claritty_kube
        set -l files $HOME/.kube/config
        test -n "$KUBECONFIG"; and set files (string split -n : -- $KUBECONFIG)[1..8]

        # Reading takes a while if they are large. Times are in whole seconds, so those of files that
        # just changed say nothing.
        set -l times
        builtin -q path; and set times (path mtime -- $files)
        set -l key "$files $times"
        test -n "$times" -a "$key" = "$__claritty_kube_key"; and return
        set -g __claritty_kube_key
        if test -n "$times"; and not path mtime --relative -- $files | string match -rq '^(?:-.*|[01])$'
            set -g __claritty_kube_key $key
        end

        set -l fish_read_limit 262144
        set -l text
        for file in $files
            test -f $file -a -r $file; or continue
            set -l part
            read -z part <$file; and set text "$text"\n"$part"
        end
        test "$text" != "$__claritty_kube_text"; or return
        set -g __claritty_kube_text $text
        set -g __claritty_kube_context
        set -g __claritty_kube_namespace

        set -l end '["\']?[ \t\r]*$'
        set -l context
        string match -rq "(?m)^current-context:[ \t]*[\"']?(?<context>[^\n\"']+?)$end" -- $text; or return
        set -g __claritty_kube_context $context
        set -l name (string escape --style=regex -- $context)

        # Items of `contexts` have a `name` and a `context` with an optional `namespace`. There may be
        # other lists and names within, so go by the indentation.
        set -l section
        set -l sections
        string match -raq '(?ms)^contexts:[^\n]*\n(?<sections>.*?)(?=^[^\s#-]|\z)' -- $text
        for section in $sections
            set -l indent (string match -r '^ *(?=- )' -- $section)[1]
            set -l items
            string match -raq "(?ms)^$indent- (?<items>.*?)(?=^$indent- |\z)" -- $section
            for item in $items
                string match -rq "(?m)^(?:$indent  )?name:[ \t]*[\"']?$name$end" -- $item; or continue
                set -l namespace
                string match -rq "(?m)^ *namespace:[ \t]*[\"']?(?<namespace>[^\n\"']+?)$end" -- $item
                and set -g __claritty_kube_namespace $namespace
                return
            end
        end
    end

    # Tell the terminal about the environment, and find out whether the context changed.
    function __claritty_report_environment
        set -l pairs branch "$(__claritty_branch)"
        test -n "$IN_NIX_SHELL"; and set -a pairs nix "$IN_NIX_SHELL" nix_name "$name"
        test -n "$DIRENV_DIR"; and set -a pairs direnv (string replace -r '^-' '' -- $DIRENV_DIR)
        __claritty_kube
        set -l gcp $GOOGLE_CLOUD_PROJECT $CLOUDSDK_ACTIVE_CONFIG_NAME
        set -l azure $AZURE_SUBSCRIPTION_NAME $AZURE_SUBSCRIPTION
        set -a pairs kube "$__claritty_kube_context" kube_ns "$__claritty_kube_namespace" \
            aws "$AWS_PROFILE" aws_vault "$AWS_VAULT" os_cloud "$OS_CLOUD" \
            gcp "$gcp[1]" azure "$azure[1]"
        test -n "$VIRTUAL_ENV"; and set -a pairs venv (string replace -r '^.*/' '' -- $VIRTUAL_ENV)
        test -n "$CONDA_DEFAULT_ENV" -a "$CONDA_DEFAULT_ENV" != base
        and set -a pairs conda (string replace -r '^.*/' '' -- $CONDA_DEFAULT_ENV)
        set -a pairs home "$HOME"

        if test "$pairs" != "$__claritty_facts"
            set -g __claritty_facts "$pairs"
            set -l report
            set -l key
            for value in $pairs
                if not set -q key[1]
                    set key $value
                    continue
                end
                if test -n "$value" -a (string length -- "$value") -le 256
                    # The terminal does not look at more than 1024 bytes.
                    set -l next (string join '&' -- $report $key=(string escape --style=url -- $value))
                    test (string length -- $next) -lt 1000; and set report $next
                end
                set key
            end
            set -g __claritty_report $report
        end
        # KUBECONFIG does not count as a change.
        set -l report $__claritty_report
        test -n "$KUBECONFIG"; and set report (string join '&' -- $report kubeconfig=1)
        printf '\e]133;P;k=e;env=%s\a' "$report"

        set -g __claritty_row 0
        if test "$CLARITTY_CONTEXT_ROWS" = 1; and not string match -rq '^(?:tmux|screen)' -- $TERM
            set -l context "$hostname $PWD $__claritty_facts"
            if test "$context" != "$__claritty_context"
                set -g __claritty_context $context
                # What a mode indicator prints would be in front of the row.
                if test $__claritty_managed = 1
                    or not string match -q 'fish_*vi*_key_bindings' -- $fish_key_bindings
                    set -g __claritty_row 1
                end
            end
        end
    end

    # Show the context again when the screen is cleared.
    function __claritty_screen_cleared
        test -n "$__claritty_context"; or return
        set -g __claritty_row 1
        __claritty_choose_prompt
    end

    # Whether a command line clears the screen, which takes the context rows along.
    function __claritty_is_clear
        string match -rq '(?:^|[;&|\n])\s*(?:clear|reset|tput\s+(?:clear|reset))(?:[\s;&|]|$)' -- $argv
    end

    # Have the prompt of the screen that is cleared with a key show the context, too.
    function __claritty_bind_clear_screen
        for mode in default insert
            set -l binding (bind --preset -M $mode ctrl-l 2>/dev/null; or bind --preset -M $mode \cl 2>/dev/null)
            string match -q '*clear*' -- $binding[1]; or continue
            string match -q '*__claritty*' -- $binding[1]; and continue
            string replace -r '(\s(?:ctrl-l|\\\\cl)\s+)' '$1__claritty_screen_cleared ' -- $binding[1] \
                | string replace -r '$' ' repaint' | source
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
        set -l expansion
        if test $__claritty_mode = full
            printf '\e]133;C;cmdline_url=%s' (string escape --style=url -- $argv[1])
            set expansion (__claritty_alias $argv[1])
            and printf ';alias_url=%s' (string escape --style=url -- $expansion)
            printf '\a'
        else
            # fish sent the C right before this event. Sending another would start a new command.
            set expansion (__claritty_alias $argv[1])
            and printf '\e]133;E;alias_url=%s\a' (string escape --style=url -- $expansion)
        end
        __claritty_is_clear $argv[1] $expansion; and set -g __claritty_context
    end

    function __claritty_postexec --on-event fish_postexec
        set -l ret $status
        if test $__claritty_mode = full
            printf '\e]133;D;%s\a' $ret
        end
        set -g __claritty_state 3
    end

    # The managed prompt. Its colors and symbols come from Claritty.
    function __claritty_draw_managed
        set -l color $CLARITTY_PROMPT_ACCENT 36
        test $status -eq 0; or set color $CLARITTY_PROMPT_ERROR 31
        string match -rq '^[0-9;]+$' -- $color[1]; or set color $color[-1]
        set -l symbol $CLARITTY_PROMPT_SYMBOL ❯
        fish_is_root_user; and set symbol $CLARITTY_PROMPT_SYMBOL_ROOT '#'
        test $__claritty_row = 1; and printf '\e]133;P;k=c\a\n\e]133;A\a'
        printf '\e[1;%sm%s\e[0m ' $color[1] $symbol[1]
    end

    # The user's prompt below a context row. Printing that first would hide $status from it.
    function __claritty_draw_with_row
        set -l text (__claritty_user_prompt $argv | string collect --no-trim-newlines)
        printf '\e]133;P;k=c\a\n\e]133;A\a%s' "$text"
    end

    function __claritty_draw_nothing
    end

    # Choose the functions that draw the next prompt.
    function __claritty_choose_prompt
        set -g __claritty_draw_right __claritty_user_right_prompt
        set -g __claritty_draw_mode __claritty_user_mode_prompt
        if test $__claritty_managed = 1
            set -g __claritty_draw __claritty_draw_managed
            set -g __claritty_draw_right __claritty_draw_nothing
            set -g __claritty_draw_mode __claritty_draw_nothing
        else if test $__claritty_row = 1
            set -g __claritty_draw __claritty_draw_with_row
        else
            set -g __claritty_draw __claritty_user_prompt
        end
    end

    # Whether a function is there and not one of the wrappers below.
    function __claritty_needs_wrapper
        functions -q $argv[1]
        and not functions --details --verbose $argv[1] | string match -q 'Claritty wrapper'
    end

    # Wrap fish_prompt to add the context row and the end-of-prompt mark, or to replace it. Prompt
    # themes define fish_prompt after this file ran, so the wrapper is put back whenever fish_prompt
    # was replaced.
    function __claritty_wrap_prompt
        functions --erase __claritty_user_prompt
        functions --copy fish_prompt __claritty_user_prompt
        function fish_prompt --description 'Claritty wrapper'
            $__claritty_draw $argv
            test $__claritty_mode = native; or printf '\e]133;B\a'
        end
    end

    # The same for fish_right_prompt, if there is one. fish draws it after the input started, the
    # marks around it tell it from input.
    function __claritty_wrap_right_prompt
        functions --erase __claritty_user_right_prompt
        functions --copy fish_right_prompt __claritty_user_right_prompt
        function fish_right_prompt --description 'Claritty wrapper'
            # Printing the mark first would hide $status from the prompt. fish joins the lines too.
            set -l text ($__claritty_draw_right $argv)
            printf '\e]133;P;k=r\a%s\e]133;P;k=r;end\a' (string join '' -- $text)
        end
    end

    # The managed prompt does not have a mode indicator, the cursor shows it.
    function __claritty_wrap_mode_prompt
        functions --erase __claritty_user_mode_prompt
        functions --copy fish_mode_prompt __claritty_user_mode_prompt
        function fish_mode_prompt --description 'Claritty wrapper'
            $__claritty_draw_mode $argv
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

        # tmux and screen keep the marks to themselves.
        set -g __claritty_managed 0
        switch $TERM
            case 'tmux*' 'screen*'
            case '*'
                test "$CLARITTY_PROMPT" = managed; and set -g __claritty_managed 1
        end
        __claritty_report_environment
        __claritty_choose_prompt

        if test $__claritty_mode != native -o $__claritty_managed = 1 -o "$CLARITTY_CONTEXT_ROWS" = 1
            and __claritty_needs_wrapper fish_prompt
            __claritty_wrap_prompt
        end
        if __claritty_needs_wrapper fish_right_prompt
            __claritty_wrap_right_prompt
        end
        if test $__claritty_managed = 1
            and __claritty_needs_wrapper fish_mode_prompt
            __claritty_wrap_mode_prompt
        end
        if test -n "$__claritty_context"; and not set -q __claritty_bound
            set -g __claritty_bound 1
            __claritty_bind_clear_screen
        end
    end
end
