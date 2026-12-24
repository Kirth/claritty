# Claritty shell integration for bash.
#
# Reports prompts, commands, exit statuses, the working directory, the git branch and a few facts
# about the environment to the terminal with OSC 133 and OSC 7. If Claritty asks for it through the
# environment (CLARITTY_PROMPT, CLARITTY_CONTEXT_ROWS), it also replaces the prompt with a single
# character and prints an empty row for the terminal to show the context on. Claritty loads this file automatically for the bash it starts. To use it
# elsewhere (on a remote host over ssh, inside tmux), source it at the end of ~/.bashrc:
#
#     [[ -r ~/.claritty.bash ]] && source ~/.claritty.bash
#
# Loading it more than once is harmless. Set CLARITTY_SHELL_INTEGRATION=0 to disable it, and
# CLARITTY_PROMPT=0, at any time, to keep your own prompt.
#
# Nothing here executes a program at a prompt.
#
# Bash 4.4 or later reports everything. Older bash (macOS ships 3.2) lacks PS0, which is needed
# to see when a command starts; there only the prompt marks and the directory are reported.

# Automatic injection. Claritty starts bash as `bash --posix` with ENV pointing at this file: in
# POSIX mode an interactive bash reads $ENV and nothing else. Leave POSIX mode, undo what the
# injection changed and run the startup files bash would have run itself (see INVOCATION in
# bash(1) and run_startup_files() in bash's shell.c). This runs at the top level, not in a
# function, so the startup files behave exactly as when bash sources them.
if [ -n "${CLARITTY_SI_BASH_INJECT-}" ]; then
    builtin set +o posix
    # POSIX mode turns these on and leaving it does not turn them off again.
    builtin shopt -u inherit_errexit shift_verbose 2>/dev/null
    _claritty_inject=$CLARITTY_SI_BASH_INJECT
    builtin unset ENV CLARITTY_SI_BASH_INJECT
    if [ -n "${CLARITTY_SI_BASH_ENV+set}" ]; then
        builtin export ENV="$CLARITTY_SI_BASH_ENV"
        builtin unset CLARITTY_SI_BASH_ENV
    fi
    # In POSIX mode the default history file is ~/.sh_history, so Claritty exported the usual
    # one. It was not in the environment before, so it should not be now.
    if [ -n "${CLARITTY_SI_BASH_UNEXPORT_HISTFILE-}" ]; then
        builtin export -n HISTFILE
        builtin unset CLARITTY_SI_BASH_UNEXPORT_HISTFILE
    fi

    if builtin shopt -q login_shell; then
        if [[ $_claritty_inject != *--noprofile* ]]; then
            [ -r /etc/profile ] && builtin source /etc/profile
            for _claritty_rcfile in "$HOME/.bash_profile" "$HOME/.bash_login" "$HOME/.profile"; do
                [ -r "$_claritty_rcfile" ] && { builtin source "$_claritty_rcfile"; break; }
            done
        fi
    elif [[ $_claritty_inject != *--norc* ]]; then
        # The system bashrc is compiled into bash (SYS_BASHRC) and differs between
        # distributions. Claritty looks for it in the bash executable; when it could not, try
        # the usual places.
        if [ -n "${CLARITTY_SI_BASH_SYS_BASHRC+set}" ]; then
            _claritty_rcfile=$CLARITTY_SI_BASH_SYS_BASHRC
            [ -n "$_claritty_rcfile" ] && [ -r "$_claritty_rcfile" ] && builtin source "$_claritty_rcfile"
        else
            for _claritty_rcfile in /etc/bash.bashrc /etc/bash/bashrc /etc/bashrc; do
                [ -r "$_claritty_rcfile" ] && { builtin source "$_claritty_rcfile"; break; }
            done
        fi
        _claritty_rcfile=${CLARITTY_SI_BASH_RCFILE:-$HOME/.bashrc}
        [ -r "$_claritty_rcfile" ] && builtin source "$_claritty_rcfile"
    fi
    builtin unset _claritty_inject _claritty_rcfile CLARITTY_SI_BASH_SYS_BASHRC CLARITTY_SI_BASH_RCFILE
fi

# Started by a wrapper from another shell, see the part about scopes below. Either as the file for
# --rcfile, which is in place of ~/.bashrc, or from PROMPT_COMMAND at the first prompt.
if [ -n "${CLARITTY_SI_BASH_NESTED-}" ]; then
    builtin unset CLARITTY_SI_BASH_NESTED
    [ -r "$HOME/.bashrc" ] && builtin source "$HOME/.bashrc"
fi
if [ -n "${CLARITTY_SI_BASH_BOOT-}" ]; then
    builtin unset CLARITTY_SI_BASH_BOOT
    _claritty_boot='[ -z "${CLARITTY_SI_BASH_BOOT-}" ] || . "$CLARITTY_SI_BASH_BOOT"'
    PROMPT_COMMAND=${PROMPT_COMMAND//"$_claritty_boot"/}
    builtin export -n PROMPT_COMMAND
    # The hooks take part from the next prompt on, so they are called here for this one.
    [[ -n ${_claritty_loaded-} ]] && _claritty_boot= || _claritty_boot=1
fi

if [[ $- == *i* && ${TERM-} != dumb && ${CLARITTY_SHELL_INTEGRATION-} != 0 && -z ${_claritty_loaded-} ]]; then
    _claritty_loaded=1

    # 0: no prompt shown yet, 1: at the prompt, 2: a command is running.
    _claritty_state=0
    # Latest history entry while at the prompt, to tell whether a command became a new one.
    _claritty_last=
    # Whether a command ran since the last prompt, and the status of the last one.
    _claritty_ran=0
    _claritty_status=0

    _claritty_mark_a=$'\\[\e]133;A\a\\]'
    _claritty_mark_b=$'\\[\e]133;B\a\\]'
    _claritty_mark_row=$'\\[\e]133;P;k=c\a\\]\\n'
    # Tells the managed prompt from others, and shows nothing.
    _claritty_mark_managed='\[\]'

    # Whether the prompt has a context row, and what the last one was about.
    _claritty_row=0
    _claritty_context=
    # The managed prompt is in use, its symbol, and what the user or theme had instead.
    _claritty_managed=0
    _claritty_symbol=
    _claritty_user_ps1=
    _claritty_user_ps2=
    # Facts about the environment: as they are, and encoded.
    _claritty_facts=
    _claritty_report=
    _claritty_kube_text=
    _claritty_kube_context=
    _claritty_kube_namespace=

    _claritty_full=0
    if (( BASH_VERSINFO[0] > 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] >= 4) )); then
        _claritty_full=1
    fi

    # Percent-encode $1 into _claritty_reply: everything but unreserved characters and `/`,
    # byte by byte.
    _claritty_encode() {
        local LC_ALL=C rest=$1 safe byte
        _claritty_reply=
        while [[ -n $rest ]]; do
            safe=${rest%%[!a-zA-Z0-9/._~-]*}
            _claritty_reply+=$safe
            rest=${rest:${#safe}}
            [[ -n $rest ]] || break
            builtin printf -v byte '%%%02X' "'${rest:0:1}"
            _claritty_reply+=$byte
            rest=${rest:1}
        done
    }

    # Set _claritty_reply to what the first word of $1 is an alias for, or to nothing if it is
    # none. Aliases at the start of the result are replaced as well, like bash does.
    _claritty_alias() {
        local LC_ALL=C text=$1 word next seen=' ' i
        _claritty_reply=
        builtin shopt -q expand_aliases || return 0
        for (( i = 0; i < 8; i++ )); do
            text=${text#"${text%%[![:space:]]*}"}
            # Names with other characters are not worth the trouble with quoting.
            word=${text%%[!a-zA-Z0-9_.+:%,-]*}
            next=${text:${#word}:1}
            [[ -z $next || $next == [$' \t\n;|&<>()'] ]] || break
            [[ -n $word && $seen != *" $word "* ]] || break
            [[ -n ${BASH_ALIASES[$word]+set} ]] || break
            if (( i )); then
                text=${BASH_ALIASES[$word]}${text:${#word}}
            else
                text=${BASH_ALIASES[$word]}
            fi
            (( ${#text} <= 1024 )) || break
            seen+="$word "
            _claritty_reply=$text
        done
    }

    _claritty_report_cwd() {
        local _claritty_reply
        _claritty_encode "$PWD"
        builtin printf '\e]7;file://%s%s\a' "$HOSTNAME" "$_claritty_reply"
    }

    # Set _claritty_reply to the git branch of the working directory, or the short hash of a detached
    # HEAD. Reads at most two small files, so there is no point in remembering anything.
    _claritty_branch() {
        local LC_ALL=C dir=$PWD git line i
        _claritty_reply=
        for (( i = 0; i < 64; i++ )); do
            git=${dir%/}/.git
            # Worktrees and submodules have a file there.
            if [[ -f $git && -r $git ]]; then
                line=
                IFS= builtin read -r -n 4096 line 2>/dev/null <"$git"
                if [[ $line == 'gitdir: '* ]]; then
                    line=${line#gitdir: }
                    [[ $line == /* ]] || line=${dir%/}/$line
                    git=$line
                fi
            fi
            if [[ -f $git/HEAD && -r $git/HEAD ]]; then
                line=
                IFS= builtin read -r -n 1024 line 2>/dev/null <"$git/HEAD"
                case $line in
                    # What git leaves there when the references are stored in another way.
                    'ref: refs/heads/.invalid') ;;
                    'ref: refs/heads/'*) _claritty_reply=${line#ref: refs/heads/} ;;
                    'ref: refs/'*) _claritty_reply=${line#ref: refs/} ;;
                    *[!0-9a-f]*) ;;
                    *) (( ${#line} < 40 )) || _claritty_reply=${line:0:7} ;;
                esac
                return 0
            fi
            [[ $dir == */?* ]] || return 0
            dir=${dir%/*}
            dir=${dir:-/}
        done
    }

    # Set _claritty_reply to the value of a simple YAML line, `key: value`.
    _claritty_yaml_value() {
        local value=${1#*:}
        value=${value#"${value%%[![:space:]]*}"}
        value=${value%"${value##*[![:space:]]}"}
        case $value in
            '"'*'"'|"'"*"'") value=${value:1:${#value}-2} ;;
        esac
        _claritty_reply=$value
    }

    # Find the current Kubernetes context and its namespace. The files are only parsed again when
    # they changed. This understands what kubectl writes, not all of YAML.
    _claritty_kube() {
        local LC_ALL=C file line text='' context='' namespace='' indent='' in_contexts=0 first=0
        local rest=${KUBECONFIG:-$HOME/.kube/config}: count=0 _claritty_reply
        local -a lines part
        # Older versions cannot read a file at once.
        (( _claritty_full )) || return 0
        while [[ -n $rest ]] && (( count++ < 8 )); do
            file=${rest%%:*}
            rest=${rest#*:}
            [[ -f $file && -r $file ]] || continue
            # There are no NUL bytes in it, so this is all of the file.
            builtin mapfile -d '' -n 1 part 2>/dev/null <"$file"
            (( ${#part[0]} < 262144 )) && text+=${part[0]}$'\n'
        done
        [[ $text != "$_claritty_kube_text" ]] || return 0
        _claritty_kube_text=$text _claritty_kube_context= _claritty_kube_namespace=
        builtin mapfile -t lines <<<"$text"

        for line in "${lines[@]}"; do
            [[ $line == current-context:* ]] || continue
            _claritty_yaml_value "$line"
            _claritty_kube_context=$_claritty_reply
            [[ -z $_claritty_reply ]] || break
        done
        [[ -n $_claritty_kube_context ]] || return 0

        # Items of `contexts` have a `name` and a `context` with an optional `namespace`. There may
        # be other lists and names within, so go by the indentation.
        for line in "${lines[@]}" end:; do
            if [[ $line == [!\ $'\t'\#-]* ]]; then
                if (( in_contexts )) && [[ $context == "$_claritty_kube_context" ]]; then
                    _claritty_kube_namespace=$namespace
                    break
                fi
                in_contexts=0 context= namespace=
                [[ $line == contexts:* ]] && in_contexts=1 first=1
                continue
            fi
            (( in_contexts )) || continue
            if (( first )); then
                first=0 indent=${line%%[! ]*}
            fi
            if [[ $line == "$indent- "* ]]; then
                if [[ $context == "$_claritty_kube_context" ]]; then
                    _claritty_kube_namespace=$namespace
                    break
                fi
                context= namespace=
                line="$indent  ${line#"$indent- "}"
            fi
            if [[ $line == "$indent  name:"* ]]; then
                _claritty_yaml_value "$line"
                context=$_claritty_reply
            elif [[ $line == [[:space:]]*namespace:* && ${line%%namespace:*} != *[![:space:]]* ]]; then
                _claritty_yaml_value "$line"
                namespace=$_claritty_reply
            fi
        done
    }

    # Tell the terminal about the environment, and find out whether the context changed.
    _claritty_report_environment() {
        local _claritty_reply facts value report='' i
        local -a pairs
        _claritty_branch
        pairs=(branch "$_claritty_reply")
        if [[ -n ${IN_NIX_SHELL-} ]]; then
            pairs+=(nix "$IN_NIX_SHELL" nix_name "${name-}")
        fi
        value=${DIRENV_DIR-}
        pairs+=(direnv "${value#-}")
        _claritty_kube
        pairs+=(
            kube "$_claritty_kube_context" kube_ns "$_claritty_kube_namespace"
            aws "${AWS_PROFILE-}" aws_vault "${AWS_VAULT-}"
            os_cloud "${OS_CLOUD-}"
            gcp "${GOOGLE_CLOUD_PROJECT:-${CLOUDSDK_ACTIVE_CONFIG_NAME-}}"
            azure "${AZURE_SUBSCRIPTION_NAME:-${AZURE_SUBSCRIPTION-}}"
        )
        value=${VIRTUAL_ENV-}
        pairs+=(venv "${value##*/}")
        value=${CONDA_DEFAULT_ENV-}
        [[ $value == base ]] || pairs+=(conda "${value##*/}")
        pairs+=(home "${HOME-}")

        local IFS=$'\1'
        facts="${pairs[*]}"
        if [[ $facts != "$_claritty_facts" ]]; then
            _claritty_facts=$facts
            for (( i = 0; i < ${#pairs[@]}; i += 2 )); do
                value=${pairs[i + 1]}
                [[ -n $value ]] && (( ${#value} <= 256 )) || continue
                _claritty_encode "$value"
                # The terminal does not look at more than 1024 bytes.
                (( ${#report} + ${#pairs[i]} + ${#_claritty_reply} < 1000 )) || continue
                report+="&${pairs[i]}=$_claritty_reply"
            done
            _claritty_report=${report#&}
        fi
        # This does not count as a change.
        report=$_claritty_report
        [[ -z ${KUBECONFIG-} ]] || report+="${report:+&}kubeconfig=1"
        builtin printf '\e]133;P;k=e;env=%s\a' "$report"

        _claritty_row=0
        if [[ ${CLARITTY_CONTEXT_ROWS-} == 1 && ${TERM-} != tmux* && ${TERM-} != screen* ]]; then
            facts=$HOSTNAME$'\1'$PWD$'\1'$facts
            [[ $facts == "$_claritty_context" ]] || _claritty_row=1
            _claritty_context=$facts
        fi
    }

    # Whether a command line, $1, clears the screen, which takes the context rows along.
    _claritty_is_clear() {
        local pattern='(^|[;&|])[[:space:]]*(clear|reset|tput[[:space:]]+(clear|reset))([[:space:];&|]|$)'
        (( ${#1} < 1000 )) && [[ $1 =~ $pattern ]]
    }

    # In place of `clear-screen`, bound with `bind -x`: the prompt gets a context row, as those above
    # are gone. Readline draws the prompt again when this returns 124.
    _claritty_clear_screen() {
        builtin printf '\e[H\e[2J'
        (( _claritty_row )) || builtin printf '\e]133;P;k=c\a\n'
        return 124
    }

    # Runs once, after the startup files.
    _claritty_bind_clear_screen() {
        [[ -o emacs || -o vi ]] || return 0
        local keymap
        for keymap in emacs-standard vi-insert vi-command; do
            if [[ $(builtin bind -m $keymap -q clear-screen 2>/dev/null) == *'"\C-l"'* ]]; then
                builtin bind -m $keymap -x '"\C-l": _claritty_clear_screen' 2>/dev/null
            fi
        done
    }

    # Set the prompts: the managed one, or the user's with marks.
    _claritty_set_prompt() {
        local row='' color symbol

        # What the user or a theme wants. Things like virtualenv put something in front of what is
        # there, or put back something from before.
        if [[ $PS1 == *"$_claritty_mark_a$_claritty_mark_managed"* ]]; then
            : # Not of interest.
        elif [[ $PS1 == *"$_claritty_mark_b"* ]]; then
            _claritty_user_ps1=${PS1//"$_claritty_mark_row"/}
            _claritty_user_ps1=${_claritty_user_ps1//"$_claritty_mark_a"/}
            _claritty_user_ps1=${_claritty_user_ps1//"$_claritty_mark_b"/}
        else
            _claritty_user_ps1=$PS1
        fi
        (( ! _claritty_row )) || row=$_claritty_mark_row

        if [[ ${CLARITTY_PROMPT-} != managed || ${TERM-} == tmux* || ${TERM-} == screen* ]]; then
            if (( _claritty_managed )); then
                _claritty_managed=0
                PS2=$_claritty_user_ps2
            fi
            PS1=$row$_claritty_mark_a$_claritty_user_ps1$_claritty_mark_b
            return
        fi

        if (( ! _claritty_managed )); then
            _claritty_managed=1
            _claritty_user_ps2=${PS2-}
        fi
        color=${CLARITTY_PROMPT_ACCENT-}
        (( ! _claritty_status )) || color=${CLARITTY_PROMPT_ERROR-}
        if [[ -z $color || $color == *[!0-9\;]* ]]; then
            (( _claritty_status )) && color=31 || color=36
        fi
        (( EUID )) && symbol=${CLARITTY_PROMPT_SYMBOL:-❯} || symbol=${CLARITTY_PROMPT_SYMBOL_ROOT:-#}
        # Nothing in it is expanded.
        _claritty_symbol=$symbol
        builtin shopt -q promptvars && symbol='${_claritty_symbol}' || symbol=${symbol//\\/\\\\}
        PS1="$row$_claritty_mark_a$_claritty_mark_managed\[\e[1;${color}m\]$symbol\[\e[0m\] $_claritty_mark_b"
        PS2='\[\e[2m\]…\[\e[0m\] '
    }

    # What this shell calls itself in marks for scopes. It is given one if a wrapper below started it, and
    # keeps the one it had if it was started in place of another shell with `exec`.
    function _claritty_new_id {
        builtin printf -v id '%x-%04x%04x%04x%04x' $$ $RANDOM $RANDOM $RANDOM $RANDOM
    }
    _claritty_scope=${CLARITTY_SI_SCOPE-}
    builtin unset CLARITTY_SI_SCOPE
    if [[ -z $_claritty_scope ]]; then
        if [[ ${CLARITTY_SCOPE-} == *:$$ ]]; then
            _claritty_scope=${CLARITTY_SCOPE%:*}
        else
            builtin printf -v _claritty_scope '%x-%04x%04x%04x%04x' $$ $RANDOM $RANDOM $RANDOM $RANDOM
        fi
    fi
    builtin export CLARITTY_SCOPE=$_claritty_scope:$$
    _claritty_wrapped=0
    # What a shell needs that does not get the environment.
    _claritty_passed_on=(
        CLARITTY_SHELL_INTEGRATION_DIR CLARITTY_CONTEXT_ROWS CLARITTY_PROMPT CLARITTY_PROMPT_SYMBOL
        CLARITTY_PROMPT_SYMBOL_ROOT CLARITTY_PROMPT_ACCENT CLARITTY_PROMPT_ERROR CLARITTY_SCOPES
        CLARITTY_SCOPES_WRAP CLARITTY_SCOPES_KEEPALIVE CLARITTY_SCOPES_SSH_EXCLUDE CLARITTY_SCOPES_REMOTE
        CLARITTY_SCOPES_REMOTE_EXCLUDE
    )

    # Add the fact $1 with the value $2 to `_claritty_scope_facts`, if there is a value.
    function _claritty_fact {
        local _claritty_reply
        [[ -n $2 ]] && (( ${#2} <= 256 )) || return 0
        _claritty_encode "$2"
        (( ${#_claritty_scope_facts} + ${#1} + ${#_claritty_reply} > 1000 )) \
            || _claritty_scope_facts+="&$1=$_claritty_reply"
    }

    # Whether $1 matches one of the patterns in $2, separated by spaces.
    function _claritty_matches {
        local pattern rest="$2 "
        while [[ -n $rest ]]; do
            pattern=${rest%% *}
            rest=${rest#* }
            [[ -z $pattern || $1 != $pattern ]] || return 0
        done
        return 1
    }

    # Whether there is a program called $1, and no function.
    function _claritty_is_free {
        ! builtin declare -F "$1" >/dev/null && builtin type -P "$1" >/dev/null
    }

    # --- Scopes: shells started from this one -----------------------------------------------------
    #
    # Commands that start an interactive shell are wrapped in functions of the same name, which tell the
    # terminal where that shell is and when it is gone (docs/scopes.md). Anything else they are used for
    # goes to the program as it is. From here on up to the end of this part, claritty.bash and
    # claritty.zsh have the same code.

    # Tell the terminal that shell $1 of kind $2 starts. The rest are pairs of facts.
    function _claritty_scope_enter {
        builtin local _claritty_scope_facts="id=$1&kind=$2&parent=$_claritty_scope"
        builtin shift 2
        while (( $# > 1 )); do
            _claritty_fact "$1" "$2"
            builtin shift 2
        done
        builtin printf '\e]133;P;k=scope;enter=%s\a' "$_claritty_scope_facts"
    }

    # Tell the terminal that shell $1 is gone, with status $2. $3 is `connection` if that can break.
    function _claritty_scope_exit {
        builtin local reason=exit
        case $2 in
            # Those of SIGHUP, SIGKILL and SIGTERM. Others are likely those of the last command.
            129|137|143) reason=signal ;;
            255) [[ ${3-} != connection ]] || reason=lost ;;
        esac
        builtin printf '\e]133;P;k=scope;exit=id=%s&status=%s&reason=%s\a' "$1" "$2" "$reason"
    }

    # Find the destination in arguments of ssh, and set `host` to it. Fails unless they ask for an
    # interactive shell.
    function _claritty_ssh_parse {
        builtin local flags flag ended=0
        host=
        while (( $# )); do
            if (( ! ended )) && [[ $1 == -- ]]; then
                ended=1
            elif (( ! ended )) && [[ $1 == -?* ]]; then
                flags=${1#-}
                while [[ -n $flags ]]; do
                    flag=${flags:0:1}
                    flags=${flags:1}
                    case $flag in
                        # No shell, no terminal, or no connection.
                        [NfnWTsOQGV]) return 1 ;;
                        [BbcDEeFIiJLlmopPRSw])
                            [[ -z $flags ]] || break
                            (( $# > 1 )) || return 1
                            builtin shift
                            ;;
                    esac
                done
            elif [[ -z $host ]]; then
                host=$1
            else
                # A command.
                return 1
            fi
            builtin shift
        done
        host=${host#ssh://}
        host=${host##*@}
        [[ -n $host ]]
    }

    # Print the configuration of ssh for some arguments. It may run commands or look up names, so do not
    # wait for long.
    function _claritty_ssh_config {
        if builtin type timeout >/dev/null 2>&1; then
            command timeout 2 ssh -G "$@"
        elif builtin type gtimeout >/dev/null 2>&1; then
            command gtimeout 2 ssh -G "$@"
        elif builtin type perl >/dev/null 2>&1; then
            command perl -e 'alarm 2; exec @ARGV' ssh -G "$@"
        fi </dev/null 2>/dev/null
    }

    # Hook for loading the integration into the shell on the other side. It is called with the id of the
    # scope, the host as typed, its address, the user and the port, and can set two arrays: options for
    # ssh in _claritty_bootstrap_options, and a command to run over there in _claritty_bootstrap_command.
    # The shell started by that has to have CLARITTY_SI_SCOPE set to the id. For now this does nothing.
    function _claritty_ssh_bootstrap_args {
        :
    }

    function _claritty_wrap_ssh {
        builtin local host= config key value ret id argument
        builtin local address= user= port= via= alive= control= permit= local_command= remote_command=
        builtin local tty= session= fork= pending=
        builtin local -a added _claritty_bootstrap_options _claritty_bootstrap_command
        if [[ ! -t 0 || ! -t 1 ]] || ! _claritty_ssh_parse "$@" \
            || _claritty_matches "$host" "${CLARITTY_SCOPES_SSH_EXCLUDE-}"; then
            command ssh "$@"
            return
        fi

        config=$(_claritty_ssh_config "$@")
        while builtin read -r key value; do
            case $key in
                hostname) address=$value ;;
                user) user=$value ;;
                port) port=$value ;;
                proxyjump) [[ $value == none ]] || via=$value ;;
                serveraliveinterval) alive=$value ;;
                controlpath) [[ $value == none ]] || control=$value ;;
                permitlocalcommand) permit=$value ;;
                localcommand) [[ $value == none ]] || local_command=$value ;;
                remotecommand) [[ $value == none ]] || remote_command=$value ;;
                requesttty) tty=$value ;;
                sessiontype) session=$value ;;
                forkafterauthentication) fork=$value ;;
            esac
        done <<<"$config"
        # What the options on the command line can say is in there as well.
        if [[ $session == none || $session == subsystem || $tty == no || $tty == false || $fork == yes ]] \
            || [[ -n $remote_command && $tty != yes && $tty != true && $tty != force ]] \
            || _claritty_matches "$address" "${CLARITTY_SCOPES_SSH_EXCLUDE-}"; then
            command ssh "$@"
            return
        fi

        _claritty_new_id
        # Without this a connection that is gone hangs for hours.
        if [[ $alive == 0 && ${CLARITTY_SCOPES_KEEPALIVE-} != 0 ]]; then
            added=(-o ServerAliveInterval=15 -o ServerAliveCountMax=4)
            for argument in "$@"; do
                case $argument in
                    *[Ss]erver[Aa]live[Ii]nterval*) added=() ;;
                esac
            done
        fi
        # ssh runs this once it is connected, which tells a broken connection from one that never was.
        # It does not if it uses the connection of another ssh.
        if [[ $permit == no && -z $local_command && -z $control ]]; then
            case ${SHELL##*/} in
                sh|bash|zsh|fish|dash|ksh)
                    pending=0
                    added+=(
                        -o PermitLocalCommand=yes
                        -o "LocalCommand=printf '\\033]133;P;k=scope;up=id=$id\\007'"
                    )
                    ;;
            esac
        fi
        if [[ ${CLARITTY_SCOPES_REMOTE-} != 0 && -z $remote_command ]] \
            && ! _claritty_matches "$host" "${CLARITTY_SCOPES_REMOTE_EXCLUDE-}" \
            && ! _claritty_matches "$address" "${CLARITTY_SCOPES_REMOTE_EXCLUDE-}"; then
            _claritty_ssh_bootstrap_args "$id" "$host" "$address" "$user" "$port"
        fi

        # The user is only of interest if it is not the same.
        argument=$host
        [[ -z $user || $user == "${USER-}" ]] || argument=$user@$host
        [[ $address != "$host" ]] || address=
        _claritty_scope_enter "$id" ssh label "$argument" host "$host" user "$user" addr "$address" \
            port "$port" via "$via" up "$pending"
        command ssh "${added[@]}" "${_claritty_bootstrap_options[@]}" "$@" \
            "${_claritty_bootstrap_command[@]}"
        ret=$?
        _claritty_scope_exit "$id" $ret connection
        return $ret
    }

    # Set `assignments` to the variables which load the integration into an interactive shell called $1
    # that is started by another program, for scope `id`.
    function _claritty_nested_env {
        builtin local dir=${CLARITTY_SHELL_INTEGRATION_DIR-}
        assignments=(CLARITTY_SI_SCOPE="$id")
        [[ -n $dir && -r $dir/claritty.bash ]] || return 0
        case $1 in
            zsh)
                [[ -z ${ZDOTDIR+set} ]] || assignments+=(CLARITTY_SI_ZDOTDIR="$ZDOTDIR")
                assignments+=(ZDOTDIR="$dir/zsh")
                ;;
            bash)
                # Runs at the first prompt, after all startup files, and cleans up behind itself.
                assignments+=(
                    CLARITTY_SI_BASH_BOOT="$dir/claritty.bash"
                    PROMPT_COMMAND='[ -z "${CLARITTY_SI_BASH_BOOT-}" ] || . "$CLARITTY_SI_BASH_BOOT"'
                )
                ;;
            fish)
                [[ -n ${XDG_DATA_DIRS-} ]] || assignments+=(CLARITTY_SI_FISH_XDG_UNSET=1)
                assignments+=(
                    CLARITTY_SI_FISH_XDG_DIR="$dir"
                    XDG_DATA_DIRS="$dir:${XDG_DATA_DIRS:-/usr/local/share:/usr/share}"
                )
                ;;
        esac
    }

    # Find the shell that nix-shell starts, and what to call it. Sets `shell`, `name` and `wants_command`.
    # Fails if it runs something else.
    function _claritty_nix_shell_parse {
        builtin local packages=0 file=
        shell=bash name= wants_command=1
        while (( $# )); do
            case $1 in
                --command|--run)
                    shell=${2-} wants_command=0
                    [[ $shell == bash || $shell == zsh || $shell == fish ]] || return 1
                    builtin shift
                    ;;
                -A|--attr) name=${2-}; builtin shift ;;
                -p|--packages) packages=1 ;;
                --arg|--argstr|--option) builtin shift; (( ! $# )) || builtin shift ;;
                -I|--keep|--exclude|-j|--max-jobs|--cores|--log-format|--builders|--store|--timeout) builtin shift ;;
                # The last one is for scripts.
                --help|--version|-i) return 1 ;;
                -*) ;;
                *)
                    if (( packages )); then
                        name+=${name:+ }$1
                    elif [[ -z $file ]]; then
                        file=$1
                    fi
                    ;;
            esac
            (( ! $# )) || builtin shift
        done
        if [[ -z $name ]]; then
            [[ -n $file && -d $file ]] || file=.
            file=$(builtin cd -- "$file" >/dev/null 2>&1 && builtin printf '%s' "$PWD")
            name=${file##*/}
        fi
        (( ${#name} <= 60 )) || name=${name:0:60}
        [[ -z ${NIX_BUILD_SHELL-} || ${NIX_BUILD_SHELL##*/} == bash ]] || wants_command=0
    }

    function _claritty_wrap_nix_shell {
        builtin local shell name wants_command id ret command= key value
        builtin local -a assignments added
        if [[ ! -t 0 || ! -t 1 ]] || ! _claritty_nix_shell_parse "$@"; then
            command nix-shell "$@"
            return
        fi

        _claritty_new_id
        assignments=() added=()
        if (( ! wants_command )); then
            _claritty_nested_env "$shell"
        elif [[ -r ${CLARITTY_SHELL_INTEGRATION_DIR-}/claritty.bash ]]; then
            # This runs after the hook of the Nix shell, and `return` keeps the shell open. Everything is
            # in there, as nothing is passed on with --pure.
            for key in "${_claritty_passed_on[@]}"; do
                builtin eval "value=\${$key-}"
                [[ -z $value ]] || builtin printf -v value 'export %s=%q; ' "$key" "$value"
                command+=$value
            done
            builtin printf -v value 'CLARITTY_SI_SCOPE=%q; . %q; return' "$id" \
                "$CLARITTY_SHELL_INTEGRATION_DIR/claritty.bash"
            added=(--command "$command$value")
        fi
        _claritty_scope_enter "$id" nix name "$name"
        command env "${assignments[@]}" nix-shell "${added[@]}" "$@"
        ret=$?
        _claritty_scope_exit "$id" $ret
        return $ret
    }

    # Find the shell that nix starts, and what to call it. Sets `shell` and `name`. Fails if it does
    # something else.
    function _claritty_nix_parse {
        builtin local mode= part
        shell= name=
        while (( $# )); do
            case $1 in
                -c|--command)
                    # Only a shell without arguments.
                    (( $# == 2 )) || return 1
                    shell=${2##*/}
                    [[ $shell == bash || $shell == zsh || $shell == fish ]] || return 1
                    break
                    ;;
                --help|--version|--phase|--build|--check|--configure|--install|--installcheck|--unpack) return 1 ;;
                --option|--arg|--argstr|--override-input|--override-flake|--redirect|-s|--set-env-var)
                    builtin shift
                    (( ! $# )) || builtin shift
                    ;;
                -I|-f|--file|-k|--keep|-u|--unset|-j|--max-jobs|--cores|--profile|--inputs-from|--update-input) builtin shift ;;
                --expr|--store|--eval-store|--builders|--log-format|--reference-lock-file|--output-lock-file) builtin shift ;;
                --experimental-features|--extra-experimental-features|--substituters|--extra-substituters) builtin shift ;;
                -*) ;;
                develop|shell)
                    if [[ -z $mode ]]; then
                        mode=$1
                    else
                        name+=${name:+ }$1
                    fi
                    ;;
                *)
                    [[ -n $mode ]] || return 1
                    part=${1##*[#/]}
                    [[ -z $part || $part == . ]] || name+=${name:+ }$part
                    ;;
            esac
            (( ! $# )) || builtin shift
        done
        [[ -n $mode ]] || return 1
        if [[ -z $shell ]]; then
            [[ $mode == develop ]] && shell=bash || shell=${SHELL##*/}
        fi
        [[ -n $name ]] || name=${PWD##*/}
        (( ${#name} <= 60 )) || name=${name:0:60}
    }

    function _claritty_wrap_nix {
        builtin local shell name id ret
        builtin local -a assignments
        if [[ ! -t 0 || ! -t 1 ]] || ! _claritty_nix_parse "$@"; then
            command nix "$@"
            return
        fi

        _claritty_new_id
        _claritty_nested_env "$shell"
        _claritty_scope_enter "$id" nix name "$name"
        command env "${assignments[@]}" nix "$@"
        ret=$?
        _claritty_scope_exit "$id" $ret
        return $ret
    }

    # A shell, $1, with the arguments that follow.
    function _claritty_wrap_shell {
        builtin local shell=$1 id ret argument login=0
        builtin local -a assignments added
        builtin shift
        for argument in "$@"; do
            case $argument in
                -l|--login) login=1 ;;
                -i|--interactive) ;;
                # A script, a command, or other startup files.
                *) login=-1; break ;;
            esac
        done
        if [[ ! -t 0 || ! -t 1 ]] || (( login < 0 )); then
            command "$shell" "$@"
            return
        fi

        _claritty_new_id
        added=()
        if [[ $shell == bash ]] && (( ! login )) && [[ -r ${CLARITTY_SHELL_INTEGRATION_DIR-}/claritty.bash ]]; then
            # It runs ~/.bashrc first. For a login shell this has no effect.
            assignments=(CLARITTY_SI_SCOPE="$id" CLARITTY_SI_BASH_NESTED=1)
            added=(--rcfile "$CLARITTY_SHELL_INTEGRATION_DIR/claritty.bash")
        else
            _claritty_nested_env "$shell"
        fi
        _claritty_scope_enter "$id" shell name "$shell"
        command env "${assignments[@]}" "$shell" "${added[@]}" "$@"
        ret=$?
        _claritty_scope_exit "$id" $ret
        return $ret
    }

    # Put the wrappers in place, except for functions there are already. Runs at the first prompt, when
    # the startup files had their turn.
    function _claritty_install_wrappers {
        builtin local name what
        _claritty_wrapped=1
        [[ ${CLARITTY_SCOPES-} != 0 && ${TERM-} != tmux* && ${TERM-} != screen* ]] || return 0
        for name in ssh nix-shell nix bash zsh fish; do
            case $name in
                bash|zsh|fish) what=shell ;;
                nix*) what=nix ;;
                *) what=$name ;;
            esac
            [[ " ${CLARITTY_SCOPES_WRAP-ssh nix shell} " == *" $what "* ]] || continue
            _claritty_is_free "$name" || continue
            case $name in
                bash|zsh|fish) what="_claritty_wrap_shell $name" ;;
                nix-shell) what=_claritty_wrap_nix_shell ;;
                *) what=_claritty_wrap_$name ;;
            esac
            builtin eval "function $name { $what \"\$@\"; }"
        done
    }
    # --- End of the common part -------------------------------------------------------------------

    # First in PROMPT_COMMAND. Returns the status it found, so hooks after it still see it.
    _claritty_prompt_begin() {
        local ret=$?
        _claritty_status=$ret
        if (( _claritty_full )); then
            # First, so that what follows is not taken for something from a shell that is gone.
            builtin printf '\e]133;P;k=scope;here=id=%s&shell=bash\a' "$_claritty_scope"
            _claritty_ran=$(( _claritty_state == 2 ))
            if (( _claritty_state == 2 )); then
                builtin printf '\e]133;D;%s\a' "$ret"
            elif (( _claritty_state == 1 )); then
                # The prompt is redrawn without a command having run (empty line, Ctrl+C).
                builtin printf '\e]133;D\a'
            fi
            _claritty_state=1
        fi
        return "$ret"
    }

    # Show the context again if the last command cleared the screen.
    _claritty_forget_cleared() {
        local entry=$_claritty_last _claritty_reply
        entry=${entry#"${entry%%[! ]*}"}
        entry=${entry#"${entry%%[!0-9]*}"}
        entry=${entry:2}
        _claritty_is_clear "$entry" && _claritty_context= && return
        _claritty_alias "$entry"
        ! _claritty_is_clear "$_claritty_reply" || _claritty_context=
    }

    # Last in PROMPT_COMMAND, so it sees the PS1 that prompt themes leave behind.
    _claritty_prompt_end() {
        local ret=$?
        _claritty_report_cwd
        if (( _claritty_full )); then
            _claritty_remember
            [[ ${PS0-} == *_claritty_* ]] || PS0+=$_claritty_ps0
            (( ! _claritty_ran )) || _claritty_forget_cleared
            (( _claritty_wrapped )) || _claritty_install_wrappers
        fi
        _claritty_report_environment
        _claritty_set_prompt
        if (( _claritty_full )) && [[ -n $_claritty_context && -z ${_claritty_bound-} ]]; then
            _claritty_bound=1
            _claritty_bind_clear_screen
        fi
        _claritty_install
        return "$ret"
    }

    # Send the output mark with the command line, $1 being the output of `history 1`. Runs
    # from PS0, after bash read the command and before it runs it.
    _claritty_output_start() {
        local entry=$1 mark _claritty_reply
        # When the line did not go into the history (HISTCONTROL, HISTIGNORE, history off)
        # this is still the entry from before: send no command line, the terminal reads it
        # from the screen.
        if [[ $entry == "$_claritty_last" ]]; then
            builtin printf '\e]133;C\a'
            return
        fi
        # Strip the number and the marker for edited entries from "  NUMBER[* ] LINE".
        entry=${entry#"${entry%%[! ]*}"}
        entry=${entry#"${entry%%[!0-9]*}"}
        _claritty_encode "${entry:2}"
        mark="cmdline_url=$_claritty_reply"
        _claritty_alias "${entry:2}"
        if [[ -n $_claritty_reply ]]; then
            _claritty_encode "$_claritty_reply"
            mark+=";alias_url=$_claritty_reply"
        fi
        builtin printf '\e]133;C;%s\a' "$mark"
    }

    if (( BASH_VERSINFO[0] > 5 || (BASH_VERSINFO[0] == 5 && BASH_VERSINFO[1] >= 3) )); then
        # bash 5.3 runs ${ ...; } in the shell itself: no forks. In an eval, because older
        # versions cannot be trusted to parse it.
        builtin eval '
            _claritty_remember() { _claritty_last=${ HISTTIMEFORMAT= builtin history 1; }; }
            _claritty_preexec() {
                _claritty_output_start "${ HISTTIMEFORMAT= builtin history 1; }"
                _claritty_state=2
            }
        '
        _claritty_ps0='${ _claritty_preexec; }'
    else
        # Subshells, but no new processes are executed. The state is set in the shell itself
        # through an arithmetic side effect in an array subscript.
        _claritty_remember() { _claritty_last=$(HISTTIMEFORMAT= builtin history 1); }
        _claritty_preexec() { _claritty_output_start "$(HISTTIMEFORMAT= builtin history 1)"; }
        _claritty_ps0='$(_claritty_preexec)${_claritty_null[_claritty_state=2]:-}'
    fi

    # Put the hooks first and last in PROMPT_COMMAND, keeping everything else. Runs on every
    # prompt, so hooks added later (a prompt theme loaded after this file) end up between them.
    _claritty_install() {
        local commands command
        # Before bash 5.1 only the first element of an array is run, which is also what the
        # string branch below reads and replaces.
        if (( BASH_VERSINFO[0] * 100 + BASH_VERSINFO[1] >= 501 )) && [[ ${PROMPT_COMMAND@a} == *a* ]]; then
            if [[ ${PROMPT_COMMAND[0]} == _claritty_prompt_begin
                && ${PROMPT_COMMAND[-1]} == _claritty_prompt_end ]]; then
                return
            fi
            commands=()
            for command in "${PROMPT_COMMAND[@]}"; do
                if [[ $command != _claritty_prompt_begin && $command != _claritty_prompt_end ]]; then
                    commands+=("$command")
                fi
            done
            PROMPT_COMMAND=(_claritty_prompt_begin "${commands[@]}" _claritty_prompt_end)
        else
            commands=${PROMPT_COMMAND-}
            if [[ $commands == _claritty_prompt_begin$'\n'* && $commands == *$'\n'_claritty_prompt_end ]]; then
                return
            fi
            commands=${commands//_claritty_prompt_begin$'\n'/}
            commands=${commands//$'\n'_claritty_prompt_end/}
            PROMPT_COMMAND=_claritty_prompt_begin$'\n'$commands$'\n'_claritty_prompt_end
        fi
    }

    _claritty_install
    if [[ -n ${_claritty_boot-} ]]; then
        _claritty_prompt_begin
        _claritty_prompt_end
    fi
elif [[ -n ${_claritty_loaded-} ]] && builtin declare -F _claritty_install >/dev/null; then
    # Loaded before. Startup files may have replaced PROMPT_COMMAND since, so make sure the
    # hooks are still there.
    _claritty_install
fi
builtin unset _claritty_boot
