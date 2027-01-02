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
        if test -n "$KUBECONFIG"
            set -l config (string escape --style=url -- "$KUBECONFIG")
            test (string length -- "$KUBECONFIG") -le 256
            and test (string length -- "$report$config") -lt 1000
            or set config 1
            set report (string join '&' -- $report kubeconfig=$config)
        end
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
        # First, so that what follows is not taken for something from a shell that is gone. In the
        # other modes fish has sent the D already.
        __claritty_report_scope
        if test $__claritty_mode = full
            printf '\e]133;D;%s\a' $ret
        end
        set -g __claritty_state 3
    end

    # The managed prompt. Its colors and symbols come from Claritty.
    function __claritty_draw_managed
        set -l color $CLARITTY_PROMPT_ACCENT 36
        # Red in production as well.
        test $status -eq 0 -a $__claritty_guarding != 1; or set color $CLARITTY_PROMPT_ERROR 31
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

    # --- Scopes: shells started from this one ---
    #
    # Commands that start an interactive shell are wrapped in functions of the same name, which tell
    # the terminal where that shell is and when it is gone (docs/scopes.md). Anything else they are
    # used for goes to the program as it is.

    function __claritty_new_id
        printf '%x-%04x%04x%04x%04x' $fish_pid (random 0 65535) (random 0 65535) (random 0 65535) (random 0 65535)
    end

    # What this shell calls itself in marks for scopes. It is given one if a wrapper below started it,
    # and keeps the one it had if it was started in place of another shell with `exec`.
    set -g __claritty_scope $CLARITTY_SI_SCOPE
    set -e CLARITTY_SI_SCOPE
    if test -z "$__claritty_scope"
        if string match -q "*:$fish_pid" -- "$CLARITTY_SCOPE"
            set -g __claritty_scope (string replace -r ':.*$' '' -- $CLARITTY_SCOPE)
        else
            set -g __claritty_scope (__claritty_new_id)
        end
    end
    set -gx CLARITTY_SCOPE $__claritty_scope:$fish_pid

    # Tell the terminal which shell is about to show a prompt.
    function __claritty_report_scope
        printf '\e]133;P;k=scope;here=id=%s&shell=fish%s\a' $__claritty_scope "$__claritty_guards"
    end

    # Tell the terminal that shell $argv[1] of kind $argv[2] starts. The rest are pairs of facts.
    function __claritty_scope_enter
        set -l facts "id=$argv[1]&kind=$argv[2]&parent=$__claritty_scope"
        set -l key
        for value in $argv[3..-1]
            if not set -q key[1]
                set key $value
                continue
            end
            if test -n "$value"; and test (string length -- "$value") -le 256
                set -l next "$facts&$key="(string escape --style=url -- $value)
                test (string length -- $next) -le 1000; and set facts $next
            end
            set key
        end
        printf '\e]133;P;k=scope;enter=%s\a' $facts
    end

    # Tell the terminal that shell $argv[1] is gone, with status $argv[2]. $argv[3] is `connection` if
    # that can break.
    function __claritty_scope_exit
        set -l reason exit
        switch $argv[2]
            # Those of SIGHUP, SIGKILL and SIGTERM. Others are likely those of the last command.
            case 129 137 143
                set reason signal
            case 255
                test "$argv[3]" = connection; and set reason lost
        end
        printf '\e]133;P;k=scope;exit=id=%s&status=%s&reason=%s\a' $argv[1] $argv[2] $reason
        # Show the context again.
        set -g __claritty_context
    end

    # Whether $argv[1] matches one of the patterns in $argv[2], separated by spaces.
    function __claritty_matches
        for pattern in (string split -n ' ' -- "$argv[2]")
            # `?` is not always a wildcard for fish.
            set pattern (string escape --style=regex -- $pattern | string replace -a '\\*' '.*' | string replace -a '\\?' '.')
            string match -rq -- "^$pattern\$" "$argv[1]"; and return 0
        end
        return 1
    end

    # Print the destination in arguments of ssh. Fails unless they ask for an interactive shell.
    function __claritty_ssh_host
        set -l host
        set -l ended 0
        while set -q argv[1]
            if test $ended = 0; and test "$argv[1]" = --
                set ended 1
            else if test $ended = 0; and string match -rq -- '^-.' "$argv[1]"
                # Flags without a value, then one with a value that may be in the same word.
                set -l parts (string match -r -- '^-([^BbcDEeFIiJLlmopPRSw]*)(.?)(.*)$' "$argv[1]")
                # No shell, no terminal, or no connection.
                string match -rq '[NfnWTsOQGV]' -- "$parts[2]"; and return 1
                if test -n "$parts[3]"; and test -z "$parts[4]"
                    set -q argv[2]; or return 1
                    set -e argv[1]
                end
            else if test -z "$host"
                set host "$argv[1]"
            else
                # A command.
                return 1
            end
            set -e argv[1]
        end
        set host (string replace -r '^(?:ssh://)?(?:.*@)?' '' -- "$host")
        test -n "$host"; and printf '%s\n' $host
    end

    # Print the configuration of ssh for some arguments. It may run commands or look up names, so do
    # not wait for long.
    function __claritty_ssh_config
        begin
            if command -sq timeout
                command timeout 2 ssh -G $argv
            else if command -sq gtimeout
                command gtimeout 2 ssh -G $argv
            else if command -sq perl
                command perl -e 'alarm 2; exec @ARGV' ssh -G $argv
            end
        end </dev/null 2>/dev/null
    end

    # --- Loading the integration on other hosts (docs/remote-integration.md) ---
    #
    # ssh gets a command that starts the shell there with the integration loaded. All of it is in that
    # command: the file `carry` in the integration directory has two lines. The first is a small script
    # in plain text, which unpacks the second. That is a compressed script which holds claritty.bash and
    # claritty.zsh. There is none for a fish on the other side.

    # Hook of the wrapper for ssh. It is called with the id of the scope, the host as typed, its address,
    # the user and the port, and can set two global lists: options for ssh in
    # __claritty_bootstrap_options, and a command to run over there in __claritty_bootstrap_command. If
    # it does not, __claritty_remote_reason says why the connection is a plain one.
    function __claritty_ssh_bootstrap_args
        set -l key "$argv[4]@$argv[3]:$argv[5]"
        # The first is what forges use. There is no shell, and they complain about commands.
        set -l patterns "git@* $CLARITTY_SCOPES_REMOTE_EXCLUDE"
        set -l file "$CLARITTY_SHELL_INTEGRATION_DIR/carry"
        set -l carry
        set -g __claritty_remote_key $key
        set -g __claritty_remote_reason
        if test -z "$argv[3]"
            # ssh could not make sense of the arguments or took too long.
            set __claritty_remote_reason config
        else if __claritty_matches "$argv[4]@$argv[3]" "$patterns"
            or __claritty_matches "$argv[4]@$argv[2]" "$patterns"
            set __claritty_remote_reason excluded
        else if __claritty_remote_has_failed $key
            set __claritty_remote_reason failed-before
        else
            test -r "$file"; and set carry (command cat -- $file)
            test (count $carry) -eq 2; or set __claritty_remote_reason nothing-to-send
        end
        test -z "$__claritty_remote_reason"; or return 0

        set -l vars SCOPE=$argv[1]
        contains -- "$CLARITTY_PRODUCTION" 1 2 3
        and set vars "$vars&PRODUCTION="(__claritty_guard_level $argv[2] $argv[3] "$argv[4]")
        for name in CONTEXT_ROWS PROMPT PROMPT_SYMBOL PROMPT_SYMBOL_ROOT PROMPT_ACCENT PROMPT_ERROR \
            SCOPES SCOPES_WRAP SCOPES_KEEPALIVE SCOPES_SSH_EXCLUDE SCOPES_REMOTE SCOPES_REMOTE_EXCLUDE \
            SCOPES_REMOTE_REMEMBER SCOPES_REMOTE_MOTD SCOPES_CONTAINERS SCOPES_CONTAINER_EXCLUDE
            set -l variable CLARITTY_$name
            test -n "$$variable"
            and set vars "$vars&$name="(string escape --style=url -- "$$variable")
        end
        # The shell of the user over there may be any, so there is nothing in this that one of them would
        # expand between single quotes.
        set -l command "exec sh -c '$carry[1]' sh '$carry[2]' '$vars'"
        if test (string length -- $command) -gt 32000
            set __claritty_remote_reason too-long
            return 0
        end
        set -g __claritty_bootstrap_command $command
        set -g __claritty_bootstrap_options -t
    end

    # Whether the command from above did not get to run although there was a connection, and it makes
    # sense to connect again without it. $argv[1] is the scope, $argv[2] the status of ssh, $argv[3] how
    # many seconds it took, and the rest are its arguments.
    function __claritty_remote_was_refused
        # Killed, or it took longer than servers wait for a login, so somebody made use of it.
        test $argv[2] -ge 128; and test $argv[2] -ne 255; and return 1
        test $argv[3] -lt 130; or return 1
        # Its state, and the seconds since the login.
        set -l progress (__claritty_remote_ask $argv[1])
        if test "$progress[1]" = none
            and command ssh -O check $argv[4..-1] </dev/null >/dev/null 2>&1
            # ssh does not tell about the login if it used the connection of another one.
            set progress auth $argv[3]
        end
        test "$progress[1]" = auth; or return 1
        __claritty_remote_remember $__claritty_remote_key
        # It may have been a menu, for example, which should not start all over.
        test "$progress[2]" -lt 5
    end

    # Ask the terminal how far scope $argv[1] got. Prints `none`, `auth` or `ready`, and the seconds since
    # the login, or nothing without an answer.
    function __claritty_remote_ask
        set -l nonce (random 0 65535)
        set -l fields (__claritty_read_report "scope;ask=id=$argv[1]&n=$nonce" $nonce 2 20)
        set -l states none auth ready
        set -q fields[2]; and test $fields[1] -lt 3; or return 1
        printf '%s\n' $states[(math $fields[1] + 1)] $fields[2]
    end

    # Send question $argv[1], which has the number $argv[2], to the terminal, and print the $argv[3] fields
    # of the answer. It consists of cursor keys, one per bit: right is 1 and left is 0. There are 16 for the
    # number, 8 for each field, and one more to the right. The `read` of fish is a line editor, so this
    # takes a sh. It waits for $argv[4] tenths of a second.
    function __claritty_read_report
        set -l keys
        for bit in 32768 16384 8192 4096 2048 1024 512 256 128 64 32 16 8 4 2 1
            set -a keys (math "bitand($argv[2], $bit)")
        end
        set keys (string replace -r '^0$' \e'[D' -- $keys | string replace -r '^[0-9]+$' \e'[C' | string join '')
        set -l count (math "8 * $argv[3] + 1")
        # Every program that starts takes a while, so there are as few as possible.
        set -l reply (command sh -c '
            modes=$(stty -g) || exit
            stty -echo -icanon min 0 time "$4"
            printf "\033]133;P;k=%s\007" "$1" >/dev/tty
            reply=
            while part=$(dd bs=512 count=1 2>/dev/null) && [ -n "$part" ]; do
                reply=$reply$part rest=${reply#*"$2"}
                [ "$rest" = "$reply" ] || [ ${#rest} -lt "$3" ] || break
            done
            stty "$modes"
            printf %s "$reply"
        ' sh $argv[1] $keys (math "3 * $count") $argv[4] 2>/dev/null </dev/tty | string collect)
        # The one at the end is always there.
        set reply (string replace -a \e'[' '' -- "$reply" | string collect)
        set keys (string replace -a \e'[' '' -- $keys)
        set -l bits (string match -r -- "$keys([CD]{"(math $count - 1)"})C" "$reply")[2]
        test -n "$bits"; or return 1
        for field in (string replace -a C 1 -- $bits | string replace -a D 0 | string match -ar '.{8}')
            set -l terms (string split '' -- $field)
            math "128*$terms[1]+64*$terms[2]+32*$terms[3]+16*$terms[4]+8*$terms[5]+4*$terms[6]+2*$terms[7]+$terms[8]"
        end
    end

    # Print the file with hosts that refused, if they are to be remembered there.
    function __claritty_remote_file
        test "$CLARITTY_SCOPES_REMOTE_REMEMBER" != 0; or return 1
        set -l base "$XDG_STATE_HOME"
        test -n "$base"; or set base "$HOME/.local/state"
        string match -q '/*' -- $base; and printf '%s\n' $base/claritty/remote-refused
    end

    # Whether host $argv[1], as `user@address:port`, refused before.
    function __claritty_remote_has_failed
        contains -- $argv[1] $__claritty_remote_failed; and return 0
        set -l file (__claritty_remote_file); and test -r $file; or return 1
        set -l now (command date +%s)
        while read -l time name
            # For 30 days.
            test "$name" = $argv[1]; and string match -rq '^[0-9]+$' -- "$time"
            and test (math $now - $time) -lt 2592000; and return 0
        end <$file
        return 1
    end

    # Remember that host $argv[1] refused.
    function __claritty_remote_remember
        string match -rq '\s' -- $argv[1]; and return 0
        set -ga __claritty_remote_failed $argv[1]
        set -l file (__claritty_remote_file); or return 0
        set -l now (command date +%s)
        set -l lines
        if test -r $file
            while read -l time name
                test "$name" != $argv[1]; and string match -rq '^[0-9]+$' -- "$time"
                and test (math $now - $time) -lt 2592000; and set -a lines "$time $name"
            end <$file
        end
        set -a lines "$now $argv[1]"
        # Private, and replaced in one go.
        printf '%s\n' $lines[-200..-1] | command sh -c '
            umask 077
            mkdir -p -- "${1%/*}" && cat >"$1.$$" && mv -f -- "$1.$$" "$1"
        ' sh $file 2>/dev/null
        return 0
    end

    # Print the value for $argv[1] in the configuration that follows, unless that is `none`.
    function __claritty_ssh_value
        string replace -rf "^$argv[1] (?!none\$)" '' -- $argv[2..-1] | read -l value
        and printf '%s\n' $value
    end

    function __claritty_wrap_ssh
        set -l host
        if not test -t 0; or not test -t 1
            command ssh $argv
            return
        end
        if not set host (__claritty_ssh_host $argv)
            or __claritty_matches "$host" "$CLARITTY_SCOPES_SSH_EXCLUDE"
            command ssh $argv
            return
        end

        set -l config (__claritty_ssh_config $argv)
        set -l address (__claritty_ssh_value hostname $config)
        set -l user (__claritty_ssh_value user $config)
        set -l port (__claritty_ssh_value port $config)
        set -l remote_command (__claritty_ssh_value remotecommand $config)
        set -l tty (__claritty_ssh_value requesttty $config)
        # What the options on the command line can say is in there as well.
        if string match -rq '^(?:sessiontype (?:none|subsystem)|requesttty (?:no|false)|forkafterauthentication yes)$' -- $config
            or begin
                test -n "$remote_command"; and not contains -- "$tty" yes true force
            end
            or __claritty_matches "$address" "$CLARITTY_SCOPES_SSH_EXCLUDE"
            command ssh $argv
            return
        end

        set -l id (__claritty_new_id)
        set -l added
        # Without this a connection that is gone hangs for hours.
        if contains -- 'serveraliveinterval 0' $config; and test "$CLARITTY_SCOPES_KEEPALIVE" != 0
            and not string match -riq serveraliveinterval -- $argv
            set added -o ServerAliveInterval=15 -o ServerAliveCountMax=4
        end
        # ssh runs this once it is connected, which tells a broken connection from one that never was.
        # It does not if it uses the connection of another ssh.
        set -l pending
        if contains -- 'permitlocalcommand no' $config
            and test -z (__claritty_ssh_value localcommand $config)(__claritty_ssh_value controlpath $config)""
            and string match -rq '(?:^|/)(?:sh|bash|zsh|fish|dash|ksh)$' -- "$SHELL"
            set pending 0
            set -a added -o PermitLocalCommand=yes \
                -o "LocalCommand=printf '\\033]133;P;k=scope;up=id=$id\\007'"
        end
        set -g __claritty_bootstrap_options
        set -g __claritty_bootstrap_command
        if test "$CLARITTY_SCOPES_REMOTE" != 0; and test -z "$remote_command"
            and not __claritty_matches "$host" "$CLARITTY_SCOPES_REMOTE_EXCLUDE"
            and not __claritty_matches "$address" "$CLARITTY_SCOPES_REMOTE_EXCLUDE"
            __claritty_ssh_bootstrap_args $id "$host" "$address" "$user" "$port"
        end
        # Left out above if there may be a connection already. Here it does no harm: without it, the shell
        # on the other side still says that it is there.
        if set -q __claritty_bootstrap_command[1]; and test -z "$pending"
            and contains -- 'permitlocalcommand no' $config
            and test -z (__claritty_ssh_value localcommand $config)""
            and string match -rq '(?:^|/)(?:sh|bash|zsh|fish|dash|ksh)$' -- "$SHELL"
            set -a __claritty_bootstrap_options -o PermitLocalCommand=yes \
                -o "LocalCommand=printf '\\033]133;P;k=scope;up=id=$id\\007'"
        end

        # The user is only of interest if it is not the same.
        set -l label $host
        test -z "$user"; or test "$user" = "$USER"; or set label $user@$host
        test "$address" = "$host"; and set address
        __claritty_scope_enter $id ssh label "$label" host "$host" user "$user" addr "$address" \
            port "$port" via (__claritty_ssh_value proxyjump $config | string collect --allow-empty) \
            up "$pending"
        set -l started (command date +%s)
        command ssh $added $__claritty_bootstrap_options $argv $__claritty_bootstrap_command
        set -l ret $status
        if set -q __claritty_bootstrap_command[1]
            and __claritty_remote_was_refused $id $ret (math (command date +%s) - $started) $argv
            printf 'claritty: %s did not accept the shell integration, connecting plainly (add it to scopes.remote_exclude to skip this)\n' $host
            command ssh $added $argv
            set ret $status
        end
        __claritty_scope_exit $id $ret connection
        return $ret
    end

    # Print variables which load the integration into an interactive shell called $argv[1] that is
    # started by another program, for scope $argv[2].
    function __claritty_nested_env
        set -l dir "$CLARITTY_SHELL_INTEGRATION_DIR"
        printf '%s\n' CLARITTY_SI_SCOPE=$argv[2]
        test -n "$dir"; and test -r "$dir/claritty.bash"; or return 0
        switch $argv[1]
            case zsh
                set -q ZDOTDIR; and printf '%s\n' CLARITTY_SI_ZDOTDIR=$ZDOTDIR
                printf '%s\n' ZDOTDIR=$dir/zsh
            case bash
                # Runs at the first prompt, after all startup files, and cleans up behind itself.
                printf '%s\n' CLARITTY_SI_BASH_BOOT=$dir/claritty.bash \
                    'PROMPT_COMMAND=[ -z "${CLARITTY_SI_BASH_BOOT-}" ] || . "$CLARITTY_SI_BASH_BOOT"'
            case fish
                set -l dirs (string join : -- $XDG_DATA_DIRS)
                if test -z "$dirs"
                    printf '%s\n' CLARITTY_SI_FISH_XDG_UNSET=1
                    set dirs /usr/local/share:/usr/share
                end
                printf '%s\n' CLARITTY_SI_FISH_XDG_DIR=$dir XDG_DATA_DIRS=$dir:$dirs
        end
    end

    # Print the shell that nix-shell starts, what to call it, and whether it takes a command. Fails if
    # it runs something else.
    function __claritty_nix_shell_parse
        set -l shell bash
        set -l name
        set -l wants_command 1
        set -l packages 0
        set -l file
        while set -q argv[1]
            switch $argv[1]
                case --command --run
                    set shell "$argv[2]"
                    set wants_command 0
                    contains -- $shell bash zsh fish; or return 1
                    set -e argv[1]
                case -A --attr
                    set name "$argv[2]"
                    set -e argv[1]
                case -p --packages
                    set packages 1
                case --arg --argstr --option
                    set -e argv[1]
                    set -e argv[1]
                case -I --keep --exclude -j --max-jobs --cores --log-format --builders --store --timeout
                    set -e argv[1]
                # The last one is for scripts.
                case --help --version -i
                    return 1
                case '-*'
                case '*'
                    if test $packages = 1
                        set -a name $argv[1]
                    else if test -z "$file"
                        set file $argv[1]
                    end
            end
            set -e argv[1]
        end
        if test -z "$name"
            test -n "$file"; and test -d "$file"; or set file $PWD
            set name (string match -r '[^/]*$' -- (realpath -- $file))
        end
        test -z "$NIX_BUILD_SHELL"; or string match -rq '(?:^|/)bash$' -- $NIX_BUILD_SHELL
        or set wants_command 0
        printf '%s\n' $shell (string sub -l 60 -- "$name") $wants_command
    end

    # Quote for bash.
    function __claritty_quote
        printf "'%s'" (string replace -a "'" "'\\''" -- "$argv[1]" | string collect --allow-empty)
    end

    function __claritty_wrap_nix_shell
        set -l parsed
        if not test -t 0; or not test -t 1; or not set parsed (__claritty_nix_shell_parse $argv)
            command nix-shell $argv
            return
        end

        set -l id (__claritty_new_id)
        set -l assignments
        set -l added
        set -l dir "$CLARITTY_SHELL_INTEGRATION_DIR"
        if test "$parsed[3]" = 0
            set assignments (__claritty_nested_env $parsed[1] $id)
        else if test -r "$dir/claritty.bash"
            # This runs after the hook of the Nix shell, and `return` keeps the shell open. Everything
            # is in there, as nothing is passed on with --pure.
            set -l line
            for key in CLARITTY_SHELL_INTEGRATION_DIR CLARITTY_CONTEXT_ROWS CLARITTY_PROMPT \
                CLARITTY_PROMPT_SYMBOL CLARITTY_PROMPT_SYMBOL_ROOT CLARITTY_PROMPT_ACCENT \
                CLARITTY_PROMPT_ERROR CLARITTY_SCOPES CLARITTY_SCOPES_WRAP CLARITTY_SCOPES_KEEPALIVE \
                CLARITTY_SCOPES_SSH_EXCLUDE CLARITTY_SCOPES_REMOTE CLARITTY_SCOPES_REMOTE_EXCLUDE \
                CLARITTY_SCOPES_REMOTE_REMEMBER CLARITTY_SCOPES_REMOTE_MOTD \
                CLARITTY_SCOPES_CONTAINERS CLARITTY_SCOPES_CONTAINER_EXCLUDE \
                CLARITTY_PRODUCTION CLARITTY_PRODUCTION_HOSTS CLARITTY_PRODUCTION_CONTEXTS
                test -n "$$key"; and set line "$line"export" $key="(__claritty_quote "$$key")'; '
            end
            set line "$line"CLARITTY_SI_SCOPE="$id; . "(__claritty_quote $dir/claritty.bash)'; return'
            set added --command $line
        end
        __claritty_scope_enter $id nix name "$parsed[2]"
        command env $assignments nix-shell $added $argv
        set -l ret $status
        __claritty_scope_exit $id $ret
        return $ret
    end

    # Print the shell that nix starts, and what to call it. Fails if it does something else.
    function __claritty_nix_parse
        set -l mode
        set -l shell
        set -l name
        while set -q argv[1]
            switch $argv[1]
                case -c --command
                    # Only a shell without arguments.
                    test (count $argv) -eq 2; or return 1
                    set shell (string match -r '[^/]*$' -- $argv[2])
                    contains -- $shell bash zsh fish; or return 1
                    break
                case --help --version --phase --build --check --configure --install --installcheck --unpack
                    return 1
                case --option --arg --argstr --override-input --override-flake --redirect -s --set-env-var
                    set -e argv[1]
                    set -e argv[1]
                case -I -f --file -k --keep -u --unset -j --max-jobs --cores --profile --inputs-from \
                    --update-input --expr --store --eval-store --builders --log-format \
                    --reference-lock-file --output-lock-file --experimental-features \
                    --extra-experimental-features --substituters --extra-substituters
                    set -e argv[1]
                case '-*'
                case '*'
                    if test -z "$mode"
                        contains -- $argv[1] develop shell; or return 1
                        set mode $argv[1]
                    else
                        set -l part (string match -r '[^#/]*$' -- $argv[1])
                        contains -- "$part" '' .; or set -a name $part
                    end
            end
            set -e argv[1]
        end
        test -n "$mode"; or return 1
        if test -z "$shell"
            set shell bash
            test $mode = develop; or set shell (string match -r '[^/]*$' -- "$SHELL")
        end
        test -n "$name"; or set name (string match -r '[^/]*$' -- $PWD)
        printf '%s\n' "$shell" (string sub -l 60 -- "$name")
    end

    function __claritty_wrap_nix
        set -l parsed
        if not test -t 0; or not test -t 1; or not set parsed (__claritty_nix_parse $argv)
            command nix $argv
            return
        end

        set -l id (__claritty_new_id)
        __claritty_scope_enter $id nix name "$parsed[2]"
        command env (__claritty_nested_env "$parsed[1]" $id) nix $argv
        set -l ret $status
        __claritty_scope_exit $id $ret
        return $ret
    end

    # A shell, $argv[1], with the arguments that follow.
    function __claritty_wrap_shell
        set -l shell $argv[1]
        set -e argv[1]
        set -l login (string match -r '^(?:-l|--login)$' -- $argv)
        # A script, a command, or other startup files.
        if not test -t 0; or not test -t 1; or string match -rvq '^(?:-l|--login|-i|--interactive)$' -- $argv
            command $shell $argv
            return
        end

        set -l id (__claritty_new_id)
        set -l assignments (__claritty_nested_env $shell $id)
        set -l added
        if test $shell = bash; and test -z "$login"; and test -r "$CLARITTY_SHELL_INTEGRATION_DIR/claritty.bash"
            # It runs ~/.bashrc first. For a login shell this has no effect.
            set assignments CLARITTY_SI_SCOPE=$id CLARITTY_SI_BASH_NESTED=1
            set added --rcfile $CLARITTY_SHELL_INTEGRATION_DIR/claritty.bash
        end
        __claritty_scope_enter $id shell name $shell
        command env $assignments $shell $added $argv
        set -l ret $status
        __claritty_scope_exit $id $ret
        return $ret
    end

    # Whether the arguments are an interactive shell and nothing else.
    function __claritty_is_shell
        string match -rq '^(?:.*/)?(?:sh|ash|bash|dash|fish|ksh|mksh|zsh)$' -- "$argv[1]"; or return 1
        not string match -rvq '^(?:-i|-l|-il|-li|--interactive|--login)$' -- $argv[2..-1]
    end

    # What a shell in a container is started with, in the shell itself: $0 is its name, $1 the identifier of
    # the scope, $2 what to call it in the prompt, or `/NAME` to go behind that of the host, and the rest are
    # its options. Nothing is written there. The prompt does all of the reporting, as that is the only thing
    # sh has (docs/containers.md). The other scripts have the same, but for the backslashes.
    set -g __claritty_contained_script 'i=$1 n=$2; shift 2
e=$(printf "\033") b=$(printf "\007") h=$(uname -n 2>/dev/null) u="#" o= c= t="&starts=0"
h=${h:-$HOSTNAME}
case $n in *[!A-Za-z0-9/._-]* | "" | /*) n=$h${n%%[!A-Za-z0-9/._-]*} ;; esac
[ "$(id -u 2>/dev/null)" = 0 ] || u="$"
p="$e]133;P;k=scope;here=id=$i&shell=${0##*/}"
case $HOME in *[!A-Za-z0-9/._-]*) d= ;; *) d="$e]133;P;k=e;env=home=$HOME$b" ;; esac
case ${BASH_VERSION:+bash}$(readlink /proc/$$/exe 2>/dev/null) in
bash*) o="\\\\[" c="\\\\]"
case $BASH_VERSION in [1-3].* | 4.[0-3].*) ;; *) t=; export PS0="$e]133;C$b" ;; esac ;;
*busybox*) o="\\\\[" c="\\\\]" ;;
*) [ -z "$BB_ASH_VERSION" ] || o="\\\\[" c="\\\\]" ;;
esac
[ -z "$KSH_VERSION$ZSH_VERSION" ] || exec "$0" "$@"
PS2="$o$e]133;P;k=s$b$c> "
p="$o$p$t$b$e]133;D;\$?$b$e]7;kitty-shell-cwd://$h\$PWD$b$d$e]133;A$b$e[1m$c$n$o$e[m$c:\$PWD $u $o$e]133;B$b$c"
if [ -n "$BASH_VERSION" ]; then
export CLARITTY_PS1="$p" CLARITTY_PS2="$PS2" PROMPT_COMMAND="PS1=\$CLARITTY_PS1 PS2=\$CLARITTY_PS2"
else
for a; do case $a in -*l* | --login)
set --; [ ! -r /etc/profile ] || . /etc/profile; [ ! -r "$HOME/.profile" ] || . "$HOME/.profile" ;; esac; done
fi
PS1=$p; export PS1 PS2; exec "$0" "$@"'

    # Print the arguments $argv[5..] with that in it. $argv[1] is the scope, $argv[2] how many of the last
    # ones are the shell and its options, $argv[3] the name patterns are for, $argv[4] is for $2 of the script.
    function __claritty_contain
        set -l rest $argv[5..-1]
        set -l at (math (count $rest) - $argv[2] + 1)
        if test "$CLARITTY_SCOPES_CONTAINERS" = 1; and test "$argv[2]" -gt 0
            and not __claritty_matches "$argv[3]" "$CLARITTY_SCOPES_CONTAINER_EXCLUDE"
            and string match -rq '^(?:.*/)?(?:sh|ash|bash|dash)$' -- $rest[$at]
            set -l options
            test $argv[2] -gt 1; and set options $rest[(math $at + 1)..-1]
            set rest $rest[1..$at] -c $__claritty_contained_script $rest[$at] $argv[1] "$argv[4]" $options
        end
        string join0 -- $rest
    end

    # Print pod, container, context, namespace, configuration, and the number of arguments for the shell if
    # it is known to be one, if kubectl opens a shell there. Fails if it does something else.
    function __claritty_kubectl_parse
        set -l mode
        set -l pod
        set -l container
        set -l context
        set -l namespace
        set -l config
        set -l count 0
        set -l stdin 0
        set -l tty 0
        while set -q argv[1]
            set -l flag
            set -l value
            switch "$argv[1]"
                case --
                    set -e argv[1]
                    set count (count $argv)
                    break
                case '--*=*'
                    set flag (string replace -r '=.*$' '' -- $argv[1])
                    set value (string replace -r '^[^=]*=' '' -- $argv[1])
                case --help
                    return 1
                case --stdin --tty
                    set flag $argv[1]
                case --quiet --insecure-skip-tls-verify --match-server-version --warnings-as-errors \
                    --disable-compression --arguments-only --attach --replace --same-node \
                    --share-processes '--keep-*'
                case '--*'
                    set -q argv[2]; or return 1
                    set flag $argv[1]
                    set value $argv[2]
                    set -e argv[1]
                case '-*'
                    # Flags without a value, then one with a value that may be in the same word.
                    set -l parts (string match -r -- '^-([^cfnslv]*)(.?)=?(.*)$' $argv[1])
                    string match -q '*h*' -- "$parts[2]"; and return 1
                    string match -q '*i*' -- "$parts[2]"; and set stdin 1
                    string match -q '*t*' -- "$parts[2]"; and set tty 1
                    if test -n "$parts[3]"
                        set flag $parts[3]
                        set value $parts[4]
                        if test -z "$value"
                            set -q argv[2]; or return 1
                            set value $argv[2]
                            set -e argv[1]
                        end
                    end
                case '*'
                    if test -z "$mode"
                        contains -- "$argv[1]" exec debug attach; or return 1
                        set mode $argv[1]
                    else if test -z "$pod"
                        set pod $argv[1]
                    else
                        # A command, the way it used to be written.
                        break
                    end
            end
            switch "$flag"
                case --stdin
                    test "$value" = false; or set stdin 1
                case --tty
                    test "$value" = false; or set tty 1
                case n --namespace
                    set namespace $value
                case c --container
                    set container $value
                case --context
                    set context $value
                case --kubeconfig
                    set config $value
            end
            set -e argv[1]
        end
        test -n "$pod"; and test $stdin$tty = 11; or return 1
        if test $mode = exec; or set -q argv[1]
            __claritty_is_shell $argv; or return 1
        end
        test $mode = exec; or set count 0
        printf '%s\n' (string replace -r '^pods?/' '' -- $pod) "$container" "$context" "$namespace" "$config" \
            $count
    end

    # Read the current context from the configuration $argv[1] of kubectl, or the usual one.
    function __claritty_kube_read
        test -z "$argv[1]"; or set -lx KUBECONFIG $argv[1]
        __claritty_kube
    end

    function __claritty_wrap_kubectl
        set -l parsed
        if not test -t 0; or not test -t 1; or not set parsed (__claritty_kubectl_parse $argv)
            command kubectl $argv
            return
        end

        __claritty_kube_read "$parsed[5]"
        set -l context $parsed[3]
        set -l namespace $parsed[4]
        test -n "$context"; or set context "$__claritty_kube_context"
        if test -z "$namespace"; and test "$context" = "$__claritty_kube_context"
            set namespace "$__claritty_kube_namespace"
        end
        set -l id (__claritty_new_id)
        __claritty_scope_enter $id kube pod "$parsed[1]" container "$parsed[2]" ns "$namespace" \
            context "$context"
        set -l more
        test -z "$parsed[2]"; or set more /$parsed[2]
        command kubectl (__claritty_contain $id $parsed[6] "$context" "$more" $argv | string split0)
        set -l ret $status
        __claritty_scope_exit $id $ret
        return $ret
    end

    # Print the container docker or podman opens a shell in, the user, and the number of arguments like for
    # kubectl. Fails if they do something else.
    function __claritty_docker_parse
        set -l mode
        set -l container
        set -l user
        set -l name
        set -l entry
        set -l stdin 0
        set -l tty 0
        while set -q argv[1]
            set -l flag
            set -l value
            switch "$argv[1]"
                case '--*=*'
                    set flag (string replace -r '=.*$' '' -- $argv[1])
                    set value (string replace -r '^[^=]*=' '' -- $argv[1])
                case --help --version --detach
                    return 1
                case --interactive --tty
                    set flag $argv[1]
                case --debug --tls --tlsverify --remote --privileged --rm --init --read-only \
                    --publish-all --no-healthcheck --oom-kill-disable --sig-proxy \
                    --disable-content-trust --quiet --replace --no-hosts --no-hostname --rmi \
                    --env-host --http-proxy --passwd --read-only-tmpfs --tls-verify --use-api-socket
                case '--*'
                    set -q argv[2]; or return 1
                    set flag $argv[1]
                    set value $argv[2]
                    set -e argv[1]
                case '-*'
                    # Flags without a value, then one with a value that may be in the same word.
                    set -l parts (string match -r -- '^-([itPqDr]*)([aceHhlmpuvw]?)=?(.*)$' $argv[1])
                    # One that is not known.
                    test -n "$parts[4]"; and test -z "$parts[3]"; and return 1
                    string match -q '*i*' -- "$parts[2]"; and set stdin 1
                    string match -q '*t*' -- "$parts[2]"; and set tty 1
                    if test -n "$parts[3]"
                        set flag $parts[3]
                        set value $parts[4]
                        if test -z "$value"
                            set -q argv[2]; or return 1
                            set value $argv[2]
                            set -e argv[1]
                        end
                    end
                case '*'
                    if test -n "$mode"
                        set container $argv[1]
                        set -e argv[1]
                        break
                    else if contains -- "$argv[1]" exec run
                        set mode $argv[1]
                    else if test "$argv[1]" != container
                        return 1
                    end
            end
            switch "$flag"
                case --interactive
                    test "$value" = false; or set stdin 1
                case --tty
                    test "$value" = false; or set tty 1
                case --detach
                    test "$value" = false; or return 1
                case u --user
                    set user (string replace -r ':.*$' '' -- $value)
                case --name
                    set name $value
                case --entrypoint
                    set entry $value
            end
            set -e argv[1]
        end
        test -n "$container"; and test $stdin$tty = 11; or return 1
        test -n "$name"; and set container $name
        if test -n "$entry"
            __claritty_is_shell $entry $argv; or return 1
        else if test $mode = exec; or set -q argv[1]
            __claritty_is_shell $argv; or return 1
        end
        # The command line of `run` stays with the container.
        set -l count 0
        test $mode != exec; or set count (count $argv)
        printf '%s\n' "$container" "$user" $count
    end

    # $argv[1] is `docker` or `podman`.
    function __claritty_wrap_docker
        set -l program $argv[1]
        set -e argv[1]
        set -l parsed
        if not test -t 0; or not test -t 1; or not set parsed (__claritty_docker_parse $argv)
            command $program $argv
            return
        end

        set -l id (__claritty_new_id)
        __claritty_scope_enter $id docker name $program container "$parsed[1]" user "$parsed[2]"
        command $program (__claritty_contain $id $parsed[3] "$parsed[1]" "$parsed[1]" $argv | string split0)
        set -l ret $status
        __claritty_scope_exit $id $ret
        return $ret
    end

    # Print the user that su starts a shell for. Fails if it runs something else.
    function __claritty_su_parse
        set -l user
        while set -q argv[1]
            switch "$argv[1]"
                case - -l --login -m -p --preserve-environment -P --pty '--shell=*' '--group=*' \
                    '--supp-group=*' -lp -pl -lP -Pl
                case -s --shell -g --group -G --supp-group -w --whitelist-environment
                    set -q argv[2]; or return 1
                    set -e argv[1]
                case '-*'
                    return 1
                case '*'
                    test -z "$user"; or return 1
                    set user $argv[1]
            end
            set -e argv[1]
        end
        test -n "$user"; or set user root
        printf '%s\n' $user
    end

    # Print the user that sudo starts a shell for. Fails if it runs something else.
    function __claritty_sudo_parse
        set -l user
        set -l login 0
        while set -q argv[1]
            switch "$argv[1]"
                case --
                    set -e argv[1]
                    break
                case --login --shell
                    set login 1
                case '--user=*'
                    set user (string replace -- --user= '' $argv[1])
                case --preserve-env '--preserve-env=*' --non-interactive --stdin --set-home --askpass \
                    --preserve-groups --reset-timestamp --bell '--group=*' '--host=*' '--prompt=*' \
                    '--chdir=*' '--chroot=*' '--close-from=*' '--command-timeout=*' '--role=*' '--type=*'
                case --user
                    set -q argv[2]; or return 1
                    set user $argv[2]
                    set -e argv[1]
                case --group --host --prompt --chdir --chroot --close-from --command-timeout --role --type
                    set -q argv[2]; or return 1
                    set -e argv[1]
                case '-*'
                    # Flags without a value, then one with a value that may be in the same word.
                    set -l parts (string match -r -- '^-([ABEHkNnPSis]*)([CDghpRrTtu]?)(.*)$' $argv[1])
                    # Things like a list or an editor.
                    test -n "$parts[4]"; and test -z "$parts[3]"; and return 1
                    string match -rq '[is]' -- "$parts[2]"; and set login 1
                    if test -n "$parts[3]"
                        set -l value $parts[4]
                        if test -z "$value"
                            set -q argv[2]; or return 1
                            set value $argv[2]
                            set -e argv[1]
                        end
                        test $parts[3] = u; and set user $value
                    end
                case '*=*'
                case '*'
                    break
            end
            set -e argv[1]
        end
        test -n "$user"; or set user root
        if not set -q argv[1]
            test $login = 1; or return 1
        else if test $login = 1
            return 1
        else if string match -rq '^(?:.*/)?su$' -- "$argv[1]"
            __claritty_su_parse $argv[2..-1]
            return
        else
            __claritty_is_shell $argv; or return 1
        end
        printf '%s\n' $user
    end

    # $argv[1] is `sudo` or `su`. The other user may not have the integration, and sudo drops the
    # environment, so this does not try to load it.
    function __claritty_wrap_sudo
        set -l program $argv[1]
        set -e argv[1]
        set -l user
        if not test -t 0; or not test -t 1; or not set user (__claritty_"$program"_parse $argv)
            command $program $argv
            return
        end

        set -l id (__claritty_new_id)
        __claritty_scope_enter $id $program user "$user"
        command $program $argv
        set -l ret $status
        __claritty_scope_exit $id $ret
        return $ret
    end

    # Print the destination of mosh. Fails if it runs a command there.
    function __claritty_mosh_parse
        set -l host
        while set -q argv[1]
            switch "$argv[1]"
                case --
                case --help --version -h
                    return 1
                case --client --server --ssh --predict --port --family --bind-server \
                    --experimental-remote-ip -p
                    set -q argv[2]; or return 1
                    set -e argv[1]
                case '-*'
                case '*'
                    test -z "$host"; or return 1
                    set host $argv[1]
            end
            set -e argv[1]
        end
        test -n "$host"; and printf '%s\n' $host
    end

    function __claritty_wrap_mosh
        set -l destination
        if not test -t 0; or not test -t 1; or not set destination (__claritty_mosh_parse $argv)
            command mosh $argv
            return
        end
        set -l host (string replace -r '^.*@' '' -- $destination)
        if test -z "$host"; or __claritty_matches "$host" "$CLARITTY_SCOPES_SSH_EXCLUDE"
            command mosh $argv
            return
        end

        set -l user
        test "$destination" = "$host"; or set user (string replace -r '@[^@]*$' '' -- $destination)
        set -l id (__claritty_new_id)
        # What it shows comes from a terminal of its own, without any marks.
        __claritty_scope_enter $id ssh host "$host" user "$user" si 0
        command mosh $argv
        set -l ret $status
        __claritty_scope_exit $id $ret
        return $ret
    end

    # Put the wrappers in place, except for functions there are already. Runs at the first prompt,
    # when the startup files had their turn.
    function __claritty_install_wrappers
        set -g __claritty_wrapped 1
        test "$CLARITTY_SCOPES" != 0; or return
        string match -rq '^(?:tmux|screen)' -- $TERM; and return
        set -l wanted ssh nix kubectl docker sudo shell
        set -q CLARITTY_SCOPES_WRAP; and set wanted (string split -n ' ' -- $CLARITTY_SCOPES_WRAP)
        if contains -- ssh $wanted; and not functions -q ssh; and command -sq ssh
            function ssh
                __claritty_wrap_ssh $argv
            end
        end
        if contains -- ssh $wanted; and not functions -q mosh; and command -sq mosh
            function mosh
                __claritty_wrap_mosh $argv
            end
        end
        if contains -- kubectl $wanted; and not functions -q kubectl; and command -sq kubectl
            function kubectl
                __claritty_wrap_kubectl $argv
            end
        end
        for name in docker podman
            if contains -- docker $wanted; and not functions -q $name; and command -sq $name
                function $name --inherit-variable name
                    __claritty_wrap_docker $name $argv
                end
            end
        end
        for name in sudo su
            if contains -- sudo $wanted; and not functions -q $name; and command -sq $name
                function $name --inherit-variable name
                    __claritty_wrap_sudo $name $argv
                end
            end
        end
        if contains -- nix $wanted
            if not functions -q nix-shell; and command -sq nix-shell
                function nix-shell
                    __claritty_wrap_nix_shell $argv
                end
            end
            if not functions -q nix; and command -sq nix
                function nix
                    __claritty_wrap_nix $argv
                end
            end
        end
        contains -- shell $wanted; or return 0
        for name in bash zsh fish
            if not functions -q $name; and command -sq $name
                function $name --inherit-variable name
                    __claritty_wrap_shell $name $argv
                end
            end
        end
    end

    # --- Production: asking before a risky command runs ------------------------------------------------
    #
    # When Enter is pressed the terminal is asked about the line, see docs/production.md. What is
    # production and what is risky is up to the terminal. CLARITTY_PRODUCTION only says when asking is
    # worth it: 1 always, 2 for lines about other places, 3 until an answer told which of these it is.

    set -g __claritty_guarding 0
    # What an answer said about that, and the Kubernetes context it was for.
    set -g __claritty_guard_known
    set -g __claritty_guard_context
    # The line that waits for another Enter.
    set -g __claritty_held

    # Print what CLARITTY_PRODUCTION is for host $argv[1] with the address $argv[2] and the user $argv[3].
    # The patterns do not leave this machine.
    function __claritty_guard_level
        test -n "$CLARITTY_PRODUCTION_HOSTS" -a -n "$argv[1]"; or begin
            echo 3
            return
        end
        for host in $argv[1] $argv[2] $argv[3]@$argv[1] $argv[3]@$argv[2]
            if __claritty_matches (string lower -- $host) "$CLARITTY_PRODUCTION_HOSTS"
                echo 1
                return
            end
        end
        echo 2
    end

    # Find out when to ask at the next prompt.
    function __claritty_guard_update
        set -g __claritty_held
        set -g __claritty_guarding 0
        contains -- "$CLARITTY_PRODUCTION" 1 2 3; or return 0
        set -g __claritty_guarding $CLARITTY_PRODUCTION
        test $__claritty_guarding = 1; and return 0
        set -l context (string lower -- "$__claritty_kube_context")
        if test -n "$CLARITTY_PRODUCTION_CONTEXTS"
            test -n "$context"; and __claritty_matches "$context" "$CLARITTY_PRODUCTION_CONTEXTS"
            and set -g __claritty_guarding 1
        else if test "$context" = "$__claritty_guard_context"
            test -n "$__claritty_guard_known"; and set -g __claritty_guarding $__claritty_guard_known
        else
            set -g __claritty_guarding 3
        end
        return 0
    end

    # In place of Enter: ask the terminal about the line if that is called for.
    function __claritty_guard_enter
        set -l text (commandline -b | string collect)
        if test $__claritty_state = 1 -a $__claritty_guarding != 0; and string match -rq '\S' -- "$text"
            commandline --is-valid 2>/dev/null
            # With an error it does not run, and if something is missing there is another line.
            if not contains -- $status 1 2; and not __claritty_guard_allows "$text"
                return
            end
        end
        if set -q argv[1]
            set fish_bind_mode $argv[1]
            commandline -f repaint-mode
        end
        commandline -f execute
    end

    # Whether a line may run.
    function __claritty_guard_allows
        set -l held $__claritty_held
        set -g __claritty_held
        set -l expansion (__claritty_alias $argv[1] | string collect)
        if test $__claritty_guarding = 2
            string match -rq 'ssh|mosh|context' -- "$argv[1] $expansion"; or return 0
        end

        set -l question long
        if test (string length -- "$argv[1]") -le 4096
            set question line=(string escape --style=url -- $argv[1] | string join '%0A')
            test -n "$expansion"
            and set question "$question;alias_url="(string escape --style=url -- $expansion | string join '%0A')
        end
        set -l nonce (random 0 65535)
        # The verdict, the rule, and whether this is production.
        set -l answer (__claritty_read_report "guard;n=$nonce;$question" $nonce 3 3)
        if set -q answer[3]
            set -g __claritty_guard_known (math 2 - $answer[3])
            set -g __claritty_guard_context (string lower -- "$__claritty_kube_context")
        end
        # Somebody else may have asked before, so what the terminal takes for confirmed may not be.
        test "$answer[1]" = 0; and return 0
        test "$answer[1]" != 1 -a "$held" = "$argv[1]"; and return 0
        if test -z "$answer[1]"
            # Without an answer in time, words that call for care decide.
            set -l words 'rm|dd|mkfs|shred|wipefs|fdisk|parted|kubectl|helm|terraform|tofu|systemctl|service'
            set words "$words|shutdown|reboot|poweroff|halt|kill|pkill|killall|drop|truncate|delete|destroy"
            if not string match -riq "(?<![a-z])(?:$words)(?![a-z])" -- "$argv[1] $expansion"
                printf '\e]133;P;k=guard;late=run\a'
                return 0
            end
            printf '\e]133;P;k=guard;late=held\a'
        end
        set -g __claritty_held $argv[1]
        return 1
    end

    # Runs after the startup files, and again as other key bindings may have been chosen since. Keys that
    # do something else are left alone.
    function __claritty_bind_enter
        for mode in default insert replace
            for key in \r \n
                set -l binding (bind --preset -M $mode $key 2>/dev/null)
                string match -rq '\sexecute(?: repaint-mode)?$' -- "$binding[1]"; or continue
                set -l own (bind --user -M $mode $key 2>/dev/null)
                and not string match -q '*__claritty_guard_enter*' -- "$own"
                and continue
                # With vi keys a line is run from one mode and the next one starts in the other.
                set -l next (string match -r -- '(?:-m|--sets-mode)[ =](\w+)' "$binding[1]")[2]
                bind --user -M $mode $key (string join ' ' __claritty_guard_enter $next)
                set -g __claritty_guards '&guard=1'
            end
        end
        # That was sent before.
        test "$__claritty_guards" = "$argv[1]"; or __claritty_report_scope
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
        __claritty_report_scope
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
        __claritty_guard_update
        test $__claritty_guarding = 0; or __claritty_bind_enter "$__claritty_guards"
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
        set -q __claritty_wrapped; or __claritty_install_wrappers
        if test -n "$__claritty_context"; and not set -q __claritty_bound
            set -g __claritty_bound 1
            __claritty_bind_clear_screen
        end
    end
end
