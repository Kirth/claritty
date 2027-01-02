# Claritty shell integration for zsh.
#
# Reports prompts, commands, exit statuses, the working directory, the git branch and a few facts
# about the environment to the terminal with OSC 133 and OSC 7. If Claritty asks for it through the
# environment (CLARITTY_PROMPT, CLARITTY_CONTEXT_ROWS), it also replaces the prompt with a single
# character and prints an empty row for the terminal to show the context on. Claritty loads this file automatically for the zsh it starts. To use it
# elsewhere (on a remote host over ssh, inside tmux), source it from ~/.zshrc:
#
#     [[ -r ~/.claritty.zsh ]] && source ~/.claritty.zsh
#
# Loading it more than once is harmless. Set CLARITTY_SHELL_INTEGRATION=0 to disable it, and
# CLARITTY_PROMPT=0, at any time, to keep your own prompt.
#
# Nothing here starts a process at a prompt.

# Sent here by the ssh of another shell with the integration. Keep what is needed to go on to the next
# host in memory, and leave nothing behind.
if [[ ${CLARITTY_SI_REMOTE_DIR-} == */claritty-ssh.* ]]; then
    builtin typeset -g _claritty_carry="$(<$CLARITTY_SI_REMOTE_DIR/carry)"
    command rm -rf -- $CLARITTY_SI_REMOTE_DIR
fi
builtin unset CLARITTY_SI_REMOTE_DIR

[[ -o interactive ]] || return 0
[[ ${TERM-} != dumb && ${CLARITTY_SHELL_INTEGRATION-} != 0 ]] || return 0
(( ! ${+_claritty_loaded} )) || return 0
builtin typeset -g _claritty_loaded=1

# 0: no prompt shown yet, 1: at the prompt, 2: a command is running.
builtin typeset -gi _claritty_state=0
builtin typeset -g _claritty_mark_a=$'%{\e]133;A\a%}' _claritty_mark_b=$'%{\e]133;B\a%}'
builtin typeset -g _claritty_right_start=$'%{\e]133;P;k=r\a%}'
builtin typeset -g _claritty_right_end=$'%{\e]133;P;k=r;end\a%}'
builtin typeset -g _claritty_mark_row=$'%{\e]133;P;k=c\a%}\n'
# Tells the managed prompt from others, and shows nothing.
builtin typeset -g _claritty_mark_managed='%{%}'

# Whether the prompt has a context row, and what the last one was about.
builtin typeset -gi _claritty_row=0
builtin typeset -g _claritty_context=
# Status of the last command.
builtin typeset -gi _claritty_status=0
# The prompt as set here, whether it is the managed one, and what the user or theme had there.
builtin typeset -g _claritty_ps1= _claritty_symbol=
builtin typeset -gi _claritty_managed=0
builtin typeset -g _claritty_user_ps1= _claritty_user_ps2= _claritty_user_rps1=
# What powerlevel10k shortens accepted lines to.
builtin typeset -g _claritty_user_transient=
# Facts about the environment: as they are, and encoded.
builtin typeset -g _claritty_facts= _claritty_report=
builtin typeset -g _claritty_kube_text= _claritty_kube_context= _claritty_kube_namespace=

# Whether to ask about commands, see the part about production below, and what an answer said about that
# for a Kubernetes context.
builtin typeset -gi _claritty_guarding=0 _claritty_guard_confirmed=0
builtin typeset -g _claritty_guard_known= _claritty_guard_context=
# The line that waits for another Enter, and those before it that were confirmed.
builtin typeset -g _claritty_held= _claritty_pending=
# Tells the terminal that this shell asks.
builtin typeset -g _claritty_guards=

builtin zmodload -F zsh/system b:sysread 2>/dev/null

# Percent-encode $1 into REPLY: everything but unreserved characters and `/`, byte by byte.
function _claritty_encode {
    builtin emulate -L zsh -o extended_glob -o no_multibyte
    REPLY=${1//(#m)[^A-Za-z0-9\/._~-]/%${(l:2::0:)$(( [##16] #MATCH ))}}
}

# Set REPLY to what the first word of $1 is an alias for, or to nothing if it is none. Aliases at
# the start of the result are replaced as well, like zsh does.
function _claritty_alias {
    builtin emulate -L zsh -o extended_glob
    builtin local text=$1 word seen=' ' separator='(|[[:space:];|&<>()])'
    builtin local -i i
    REPLY=
    for (( i = 0; i < 8; i++ )); do
        text=${text##[[:space:]]#}
        # Names with other characters are not worth the trouble with quoting.
        word=${text%%[^A-Za-z0-9_.+:%,-]*}
        [[ -n $word && ${text:${#word}:1} == ${~separator} && $seen != *" $word "* ]] || break
        (( ${+aliases[$word]} )) || break
        if (( i )); then
            text=${aliases[$word]}${text:${#word}}
        else
            text=${aliases[$word]}
        fi
        (( ${#text} <= 1024 )) || break
        seen+="$word "
        REPLY=$text
    done
}

function _claritty_report_cwd {
    builtin emulate -L zsh
    builtin local REPLY
    _claritty_encode "$PWD"
    builtin print -rn -- $'\e]7;file://'"${HOST}${REPLY}"$'\a'
}

# Read a regular file into REPLY, at most $2 bytes of it.
function _claritty_read {
    REPLY=
    [[ -f $1 && -r $1 ]] && builtin sysread -s $2 REPLY < $1 2>/dev/null
}

# Set REPLY to the git branch of the working directory, or the short hash of a detached HEAD. Reads
# at most two small files, so there is no point in remembering anything.
function _claritty_branch {
    builtin emulate -L zsh
    builtin local dir=$PWD git
    builtin local -i i
    REPLY=
    for (( i = 0; i < 64; i++ )); do
        git=${dir%/}/.git
        # Worktrees and submodules have a file there.
        if [[ -f $git ]] && _claritty_read $git 4096 && [[ $REPLY == 'gitdir: '* ]]; then
            git=${${REPLY#gitdir: }%%$'\n'*}
            [[ $git == /* ]] || git=${dir%/}/$git
        fi
        if _claritty_read $git/HEAD 1024; then
            REPLY=${REPLY%%$'\n'*}
            case $REPLY in
                # What git leaves there when the references are stored in another way.
                ('ref: refs/heads/.invalid') REPLY= ;;
                ('ref: refs/heads/'*) REPLY=${REPLY#ref: refs/heads/} ;;
                ('ref: refs/'*) REPLY=${REPLY#ref: refs/} ;;
                (*) [[ ${#REPLY} -ge 40 && $REPLY != *[^0-9a-f]* ]] && REPLY=${REPLY[1,7]} || REPLY= ;;
            esac
            return 0
        fi
        [[ $dir == */?* ]] || break
        dir=${dir:h}
    done
    REPLY=
}

# Set REPLY to the value of a simple YAML line, `key: value`.
function _claritty_yaml_value {
    REPLY=${${1#*:}##[[:space:]]#}
    REPLY=${REPLY%%[[:space:]]#}
    [[ $REPLY == (\"*\"|\'*\') ]] && REPLY=${REPLY[2,-2]}
    return 0
}

# Find the current Kubernetes context and its namespace. The files are only parsed again when they
# changed. This understands what kubectl writes, not all of YAML.
function _claritty_kube {
    builtin emulate -L zsh -o extended_glob -o no_multibyte
    builtin local text file line indent context namespace REPLY
    builtin local -a files lines
    builtin local -i in_contexts first
    files=(${(s.:.)${KUBECONFIG:-$HOME/.kube/config}})
    for file in ${files[1,8]}; do
        _claritty_read $file 262144 && (( ${#REPLY} < 262144 )) && text+=$REPLY$'\n'
    done
    [[ $text != "$_claritty_kube_text" ]] || return 0
    _claritty_kube_text=$text _claritty_kube_context= _claritty_kube_namespace=

    lines=(${(f)text})
    for line in ${(M)lines:#current-context:*}; do
        _claritty_yaml_value $line
        _claritty_kube_context=$REPLY
        [[ -z $REPLY ]] || break
    done
    [[ -n $_claritty_kube_context ]] || return 0

    # Items of `contexts` have a `name` and a `context` with an optional `namespace`. There may be
    # other lists and names within, so go by the indentation.
    for line in $lines 'end:'; do
        if [[ $line == [^[:space:]\#-]* ]]; then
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
            first=0 indent=${line%%[^[:space:]]*}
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
            _claritty_yaml_value $line
            context=$REPLY
        elif [[ $line == [[:space:]]##namespace:* ]]; then
            _claritty_yaml_value $line
            namespace=$REPLY
        fi
    done
}

# Tell the terminal about the environment, and find out whether the context changed.
function _claritty_report_environment {
    builtin emulate -L zsh
    builtin local REPLY facts key value report=
    builtin local -a pairs
    _claritty_branch
    pairs=(branch "$REPLY")
    [[ -z ${IN_NIX_SHELL-} ]] || pairs+=(nix "$IN_NIX_SHELL" nix_name "${name-}")
    pairs+=(direnv "${${DIRENV_DIR-}#-}")
    _claritty_kube
    pairs+=(
        kube "$_claritty_kube_context" kube_ns "$_claritty_kube_namespace"
        aws "${AWS_PROFILE-}" aws_vault "${AWS_VAULT-}"
        os_cloud "${OS_CLOUD-}"
        gcp "${GOOGLE_CLOUD_PROJECT:-${CLOUDSDK_ACTIVE_CONFIG_NAME-}}"
        azure "${AZURE_SUBSCRIPTION_NAME:-${AZURE_SUBSCRIPTION-}}"
        venv "${${VIRTUAL_ENV-}:t}"
    )
    [[ ${CONDA_DEFAULT_ENV-} == base ]] || pairs+=(conda "${${CONDA_DEFAULT_ENV-}:t}")
    pairs+=(home "${HOME-}")

    facts=${(pj:\0:)pairs}
    if [[ $facts != "$_claritty_facts" ]]; then
        _claritty_facts=$facts
        for key value in "${(@)pairs}"; do
            [[ -n $value ]] && (( ${#value} <= 256 )) || continue
            _claritty_encode "$value"
            # The terminal does not look at more than 1024 bytes.
            (( ${#report} + ${#key} + ${#REPLY} < 1000 )) && report+="&$key=$REPLY"
        done
        _claritty_report=${report#&}
    fi
    # This does not count as a change.
    report=$_claritty_report
    if [[ -n ${KUBECONFIG-} ]]; then
        _claritty_encode "$KUBECONFIG"
        (( ${#KUBECONFIG} <= 256 && ${#report} + ${#REPLY} < 1000 )) || REPLY=1
        report+=${report:+&}kubeconfig=$REPLY
    fi
    builtin print -rn -- $'\e]133;P;k=e;env='"$report"$'\a'

    _claritty_row=0
    if [[ ${CLARITTY_CONTEXT_ROWS-} == 1 && ${TERM-} != (tmux|screen)* ]]; then
        facts=$HOST$'\0'$PWD$'\0'$facts
        [[ $facts == "$_claritty_context" ]] || _claritty_row=1
        _claritty_context=$facts
    fi
}

# Whether the prompt is managed. This can change at any time.
function _claritty_is_managed {
    [[ ${CLARITTY_PROMPT-} == managed && ${TERM-} != (tmux|screen)* ]]
}

# Set the prompts: the managed one, or the user's with marks.
function _claritty_mark_prompts {
    [[ -o prompt_percent ]] || return 0
    builtin local subst=0 bang=0
    [[ ! -o prompt_subst ]] || subst=1
    [[ ! -o prompt_bang ]] || bang=1
    builtin emulate -L zsh -o extended_glob
    builtin local row= right=

    # What the user or a theme wants. Things like virtualenv put something in front of what is there,
    # or put back something from before.
    if [[ $PS1 == *"$_claritty_mark_a$_claritty_mark_managed"* ]]; then
        # Not of interest.
    elif [[ $PS1 == *"$_claritty_mark_b"* ]]; then
        _claritty_user_ps1=${${PS1//"$_claritty_mark_row"/}//"$_claritty_mark_a"/}
        _claritty_user_ps1=${_claritty_user_ps1//"$_claritty_mark_b"/}
    else
        _claritty_user_ps1=$PS1
    fi
    (( ! _claritty_row )) || row=$_claritty_mark_row

    # The prompt start and end marks live in PS1, so they land after PROMPT_SP and on the row
    # the prompt is drawn on. Prompt themes rebuild PS1 in their own precmd, which runs before
    # _claritty_precmd, so the marks are added back when they are missing.
    if _claritty_is_managed; then
        if (( ! _claritty_managed )); then
            _claritty_user_ps2=$PS2 _claritty_user_rps1=${RPS1:-$RPROMPT}
            _claritty_managed=1
        elif [[ -n $RPS1$RPROMPT ]]; then
            _claritty_user_rps1=${RPS1:-$RPROMPT}
        fi

        builtin local color=${CLARITTY_PROMPT_ACCENT-} symbol=${CLARITTY_PROMPT_SYMBOL:-❯}
        # Red in production as well.
        (( ! _claritty_status && _claritty_guarding != 1 )) || color=${CLARITTY_PROMPT_ERROR-}
        [[ $color == [0-9\;]## ]] || color=$(( _claritty_status || _claritty_guarding == 1 ? 31 : 36 ))
        (( EUID )) || symbol=${CLARITTY_PROMPT_SYMBOL_ROOT:-#}
        _claritty_symbol=${symbol//\%/%%}
        (( ! bang )) || _claritty_symbol=${_claritty_symbol//\!/!!}
        # Nothing in it is expanded.
        (( ! subst )) && symbol=$_claritty_symbol || symbol='${_claritty_symbol}'
        PS1="$row$_claritty_mark_a$_claritty_mark_managed%{"$'\e[1;'"${color}m%}$symbol%{"$'\e[0m%} '"$_claritty_mark_b"
        # This would replace the prompt after the last hook for accepted lines.
        if [[ -n ${_p9k_transient_prompt-} ]]; then
            _claritty_user_transient=$_p9k_transient_prompt _p9k_transient_prompt=
        fi
        PS2=$'%{\e[2m%}…%{\e[0m%} '
        [[ -z $RPS1$RPROMPT ]] || RPS1= RPROMPT=
        [[ -z ${RPS2-}${RPROMPT2-} ]] || RPS2= RPROMPT2=
        _claritty_ps1=$PS1
        return 0
    fi

    if (( _claritty_managed )); then
        _claritty_managed=0
        PS2=$_claritty_user_ps2
        if [[ -n $_claritty_user_transient ]]; then
            : ${_p9k_transient_prompt:=$_claritty_user_transient}
        fi
        [[ -n $RPS1$RPROMPT ]] || RPS1=$_claritty_user_rps1
    fi
    PS1=$row$_claritty_mark_a$_claritty_user_ps1$_claritty_mark_b
    _claritty_ps1=$PS1

    # zsh draws the right prompt after PS1, and again whenever input made room for it. The marks
    # around it tell it from input. RPS1 and RPROMPT share their value, but the one that was never
    # assigned reads as empty.
    right=${RPS1:-$RPROMPT}
    if [[ -n $right && $right != "$_claritty_right_start"*"$_claritty_right_end" ]]; then
        right=${right//"$_claritty_right_start"/}
        RPS1=$_claritty_right_start${right//"$_claritty_right_end"/}$_claritty_right_end
    fi
}

# Line editor hook for the managed prompt. Themes change the prompt while it shows (when something
# they waited for arrived) and once a line was accepted (to a shorter one).
function _claritty_keep_prompt {
    if (( _claritty_managed )) && [[ $PS1 != "$_claritty_ps1" || -n $RPS1$RPROMPT ]]; then
        PS1=$_claritty_ps1 RPS1= RPROMPT=
        builtin zle .reset-prompt
    fi
}

# Line editor hook that tells the terminal what is in front of the cursor, for completing paths. Without
# a line there is nothing to complete.
function _claritty_report_line {
    builtin emulate -L zsh
    builtin local REPLY line=$LBUFFER mark=$'\e]133;P;k=line'
    if [[ -n $PREBUFFER || $RBUFFER == [^[:space:]]* ]] || (( ${#line} > 2048 )); then
        line=$'\n'
    fi
    [[ $line != "$_claritty_line" ]] || return 0
    _claritty_line=$line
    if [[ $line != *$'\n'* ]]; then
        _claritty_encode "$line"
        (( ${#REPLY} > 2048 )) || mark+=";line=$REPLY"
    fi
    builtin print -rn -- "$mark"$'\a'
}

# In place of `reset-prompt`, which themes call once they changed the prompt. No hook would run after
# that until the next key.
function _claritty_reset_prompt {
    (( ! _claritty_managed )) || PS1=$_claritty_ps1 RPS1= RPROMPT=
    builtin zle .reset-prompt
}

# In place of `clear-screen`: the prompt gets a context row, as those above are gone.
function _claritty_clear_screen {
    if (( ! _claritty_row )) && [[ -n $_claritty_context ]]; then
        _claritty_row=1
        _claritty_mark_prompts
        builtin zle .reset-prompt
    fi
    builtin zle .clear-screen
}

# Load what is needed to add hooks to the line editor. Loading a function again would fail.
function _claritty_load_hook_widgets {
    [[ -o zle ]] && builtin zmodload zsh/zle zsh/zleparameter 2>/dev/null || return 1
    (( ${+functions[add-zle-hook-widget]} )) \
        || builtin autoload -Uz +X add-zle-hook-widget 2>/dev/null
}

# Make sure the hooks of the line editor are there. Others may replace them at any time.
function _claritty_install_widgets {
    builtin typeset -g _claritty_line=
    _claritty_load_hook_widgets || return 0
    builtin emulate -L zsh
    if [[ -n $_claritty_context && ${widgets[clear-screen]-} == builtin ]]; then
        builtin zle -N clear-screen _claritty_clear_screen
    fi
    if [[ ${widgets[zle-line-pre-redraw]-} != user:azhw:* || -z ${_claritty_reports_line-} ]]; then
        builtin typeset -g _claritty_reports_line=1
        add-zle-hook-widget line-pre-redraw _claritty_report_line 2>/dev/null
        # Lost along with it.
        (( ! _claritty_managed )) \
            || add-zle-hook-widget line-pre-redraw _claritty_keep_prompt 2>/dev/null
    fi
    (( _claritty_managed )) || return 0
    if [[ ${widgets[reset-prompt]-} == builtin ]]; then
        builtin zle -N reset-prompt _claritty_reset_prompt
    fi
    # This one does not use the widget.
    if [[ -n ${functions[prompt_pure_reset_prompt]-} \
        && ${functions[prompt_pure_reset_prompt]} != *_claritty_ps1* ]]; then
        functions[prompt_pure_reset_prompt]="(( ! _claritty_managed )) || PS1=\$_claritty_ps1 RPS1=
            ${functions[prompt_pure_reset_prompt]}"
    fi
    if [[ ${widgets[zle-line-finish]-} != user:azhw:* ]]; then
        add-zle-hook-widget line-finish _claritty_keep_prompt 2>/dev/null
    fi
}

# Line editor hook for a single prompt, used when _claritty_precmd was not the last precmd hook.
# Draw the prompt again if a later one dropped the marks. The next time there is none: some themes
# make themselves the last hook in every precmd, but by now they had their turn.
function _claritty_line_init {
    add-zle-hook-widget -d line-init _claritty_line_init
    precmd_functions=(${precmd_functions:#_claritty_precmd} _claritty_precmd)
    if [[ $PS1 != "$_claritty_ps1" ]] || { (( _claritty_managed )) && [[ -n $RPS1$RPROMPT ]] }; then
        _claritty_mark_prompts
        builtin zle .reset-prompt
    fi
}

# What this shell calls itself in marks for scopes. It is given one if a wrapper below started it, and
# keeps the one it had if it was started in place of another shell with `exec`.
function _claritty_new_id {
    builtin emulate -L zsh
    id=$(( [##36] $$ ))-$(( [##36] RANDOM * 32768 + RANDOM ))$(( [##36] RANDOM * 32768 + RANDOM ))
}
builtin typeset -g _claritty_scope=${CLARITTY_SI_SCOPE-}
builtin unset CLARITTY_SI_SCOPE
if [[ -z $_claritty_scope ]]; then
    if [[ ${CLARITTY_SCOPE-} == *:$$ ]]; then
        _claritty_scope=${CLARITTY_SCOPE%:*}
    else
        () { builtin local id; _claritty_new_id; _claritty_scope=$id }
    fi
fi
builtin export CLARITTY_SCOPE=$_claritty_scope:$$
builtin typeset -gi _claritty_wrapped=0
# What a shell needs that does not get the environment.
builtin typeset -ga _claritty_passed_on
_claritty_passed_on=(
    CLARITTY_SHELL_INTEGRATION_DIR CLARITTY_CONTEXT_ROWS CLARITTY_PROMPT CLARITTY_PROMPT_SYMBOL
    CLARITTY_PROMPT_SYMBOL_ROOT CLARITTY_PROMPT_ACCENT CLARITTY_PROMPT_ERROR CLARITTY_SCOPES
    CLARITTY_SCOPES_WRAP CLARITTY_SCOPES_KEEPALIVE CLARITTY_SCOPES_SSH_EXCLUDE CLARITTY_SCOPES_REMOTE
    CLARITTY_SCOPES_REMOTE_EXCLUDE CLARITTY_SCOPES_REMOTE_REMEMBER CLARITTY_SCOPES_REMOTE_MOTD
    CLARITTY_SCOPES_CONTAINERS CLARITTY_SCOPES_CONTAINER_EXCLUDE
    CLARITTY_PRODUCTION CLARITTY_PRODUCTION_HOSTS CLARITTY_PRODUCTION_CONTEXTS
)

# Tell the terminal which shell is about to show a prompt.
function _claritty_report_scope {
    builtin print -rn -- $'\e]133;P;k=scope;here=id='"$_claritty_scope&shell=zsh$_claritty_guards"$'\a'
}

# Add the fact $1 with the value $2 to `_claritty_scope_facts`, if there is a value.
function _claritty_fact {
    builtin emulate -L zsh
    builtin local REPLY
    [[ -n $2 ]] && (( ${#2} <= 256 )) || return 0
    _claritty_encode "$2"
    (( ${#_claritty_scope_facts} + ${#1} + ${#REPLY} > 1000 )) || _claritty_scope_facts+="&$1=$REPLY"
}

# Whether $1 matches one of the patterns in $2, separated by spaces.
function _claritty_matches {
    builtin emulate -L zsh
    builtin local pattern
    for pattern in ${(s: :)2}; do
        [[ $1 != ${~pattern} ]] || return 0
    done
    return 1
}

# Whether there is a program called $1, and no function.
function _claritty_is_free {
    (( ! ${+functions[$1]} && ${+commands[$1]} ))
}

# --- Scopes: shells started from this one -----------------------------------------------------
#
# Commands that start an interactive shell are wrapped in functions of the same name, which tell the
# terminal where that shell is and when it is gone (docs/scopes.md). Anything else they are used for
# goes to the program as it is. From here on up to the end of this part, claritty.bash and
# claritty.zsh have the same code.

# Tell the terminal that shell $1 of kind $2 starts. The rest are pairs of facts.
function _claritty_scope_enter {
    builtin emulate -L zsh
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
    # Show the context again.
    _claritty_context=
}

# Find the destination in arguments of ssh, and set `host` to it. Fails unless they ask for an
# interactive shell.
function _claritty_ssh_parse {
    builtin emulate -L zsh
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

# --- Loading the integration on other hosts (docs/remote-integration.md) ---
#
# ssh gets a command that starts the shell there with the integration loaded. All of it is in that
# command: `_claritty_carry` on a remote host, or the file `carry` in the integration directory, has two
# lines. The first is a small script in plain text, which unpacks the second. That is a compressed
# script which holds claritty.bash and claritty.zsh.

# Hook of the wrapper for ssh. It is called with the id of the scope, the host as typed, its address, the
# user and the port, and can set two arrays: options for ssh in _claritty_bootstrap_options, and a
# command to run over there in _claritty_bootstrap_command. If it does not, _claritty_remote_reason says
# why the connection is a plain one.
function _claritty_ssh_bootstrap_args {
    builtin emulate -L zsh
    builtin local id=$1 host=$2 address=$3 user=$4 key=${4}@${3}:${5}
    builtin local carry= name value vars level line=$'\n' _claritty_reply REPLY
    # The first is what forges use. There is no shell, and they complain about commands.
    builtin local patterns="git@* ${CLARITTY_SCOPES_REMOTE_EXCLUDE-}"
    _claritty_remote_reason=
    if [[ -z $address ]]; then
        # ssh could not make sense of the arguments or took too long.
        _claritty_remote_reason=config
    elif _claritty_matches "$user@$address" "$patterns" || _claritty_matches "$user@$host" "$patterns"; then
        _claritty_remote_reason=excluded
    elif _claritty_remote_has_failed "$key"; then
        _claritty_remote_reason=failed-before
    else
        carry=${_claritty_carry-}
        if [[ -z $carry && -r ${CLARITTY_SHELL_INTEGRATION_DIR-}/carry ]]; then
            carry=$(<"$CLARITTY_SHELL_INTEGRATION_DIR/carry")
        fi
        [[ $carry == *"$line"* ]] || _claritty_remote_reason=nothing-to-send
    fi
    [[ -z $_claritty_remote_reason ]] || return 0

    vars="SCOPE=$id"
    if [[ ${CLARITTY_PRODUCTION-} == [123] ]]; then
        _claritty_guard_level "$host" "$address" "$user"
        vars+="&PRODUCTION=$level"
    fi
    for name in "${_claritty_passed_on[@]}"; do
        [[ $name != CLARITTY_SHELL_INTEGRATION_DIR && $name != CLARITTY_PRODUCTION* ]] || continue
        builtin eval "value=\${$name-}"
        [[ -n $value ]] || continue
        # Either shell has a variable of its own for the result.
        _claritty_reply= REPLY=
        _claritty_encode "$value"
        vars+="&${name#CLARITTY_}=$_claritty_reply$REPLY"
    done
    # The shell of the user over there may be any, so there is nothing in this that one of them would
    # expand between single quotes.
    value="exec sh -c '${carry%%"$line"*}' sh '${carry#*"$line"}' '$vars'"
    if (( ${#value} > 32000 )); then
        _claritty_remote_reason=too-long
        return 0
    fi
    _claritty_bootstrap_command=("$value")
    _claritty_bootstrap_options=(-t)
    # The wrapper leaves this out if there may be a connection already. Here it does no harm: without
    # it, the shell on the other side still says that it is there.
    if [[ -n $control && $permit == no && -z $local_command ]]; then
        case ${SHELL##*/} in
            sh|bash|zsh|fish|dash|ksh)
                _claritty_bootstrap_options+=(
                    -o PermitLocalCommand=yes
                    -o "LocalCommand=printf '\\033]133;P;k=scope;up=id=$id\\007'"
                )
                ;;
        esac
    fi
    _claritty_remote_key=$key
}

# Whether the command from above did not get to run although there was a connection, and it makes sense
# to connect again without it. $1 is the scope, $2 the status of ssh, $3 how many seconds it took, and
# the rest are its arguments.
function _claritty_remote_was_refused {
    builtin emulate -L zsh
    builtin local id=$1 ret=$2 elapsed=$3 state= age=0
    builtin shift 3
    # Killed, or it took longer than servers wait for a login, so somebody made use of it.
    (( ( ret < 128 || ret == 255 ) && elapsed < 130 )) || return 1
    _claritty_remote_ask "$id"
    if [[ $state == none && -n $control ]] && command ssh -O check "$@" </dev/null >/dev/null 2>&1; then
        # ssh does not tell about the login if it used the connection of another one.
        state=auth age=$elapsed
    fi
    [[ $state == auth ]] || return 1
    _claritty_remote_remember "$_claritty_remote_key"
    # It may have been a menu, for example, which should not start all over.
    (( age < 5 ))
}

# Ask the terminal how far scope $1 got. Sets `state` to `none`, `auth`, `ready`, or `unknown` without an
# answer, and `age` to the seconds since the login. This works on any host, the terminal is at the end of
# every chain.
function _claritty_remote_ask {
    builtin emulate -L zsh
    builtin local modes nonce=$RANDOM _claritty_fields=
    state=unknown age=0
    modes=$(command stty -g 2>/dev/null) || return 0
    command stty -echo -icanon 2>/dev/null
    builtin printf '\e]133;P;k=scope;ask=id=%s&n=%s\a' "$1" "$nonce"
    _claritty_read_report "$nonce" 2
    command stty "$modes" 2>/dev/null
    builtin set -- $(( _claritty_fields / 256 )) $(( _claritty_fields % 256 )) "$_claritty_fields"
    [[ -n $3 ]] || return 0
    case $1 in
        0) state=none ;;
        1) state=auth ;;
        2) state=ready ;;
    esac
    age=$2
}

# Read the answer of the terminal to a question with the number $1, which has $2 fields. Sets
# `_claritty_fields` to them as a single number with 8 bits for each, or to nothing without an answer.
# It consists of cursor keys, one per bit: right is 1 and left is 0. There are 16 for the number, those of
# the fields, and one more to the right. $3 is how many seconds to wait, 2 without it. What was typed
# before the answer is in `_claritty_typed`.
function _claritty_read_report {
    builtin emulate -L zsh
    builtin local escape=$'\e[' reply= raw= part= keys= bit=32768 count=$(( 8 * $2 + 1 )) value=0
    _claritty_fields= _claritty_typed=
    while (( bit )); do
        if (( $1 & bit )); then keys+=C; else keys+=D; fi
        bit=$(( bit / 2 ))
    done
    # Whatever was typed before may be in front of it.
    # `read` only waits for the first byte that long, so a key that is not a part of an answer would
    # leave it waiting for the rest. In a widget the terminal is in the right mode to do without.
    while part= && if (( ${3:-0} )) && builtin zmodload -F zsh/system b:sysread 2>/dev/null; then
        builtin sysread -t $3 part
    else
        IFS= builtin read -r -s -t "${3:-2}" -d C part && part+=C
    fi; do
        raw+=$part
        reply=${raw//"$escape"/}
        part=${reply#*"$keys"}
        [[ $part != "$reply" ]] || continue
        (( ${#part} >= count )) || continue
        part=${part:0:$count}
        [[ $part != *[!CD]* ]] || return 0
        while (( ${#part} > 1 )); do
            value=$(( 2 * value ))
            [[ $part != C* ]] || value=$(( value + 1 ))
            part=${part#?}
        done
        _claritty_fields=$value
        _claritty_typed=${raw%%"$escape"[CD]*}${raw##*"$escape"[CD]}
        return 0
    done
    _claritty_typed=$raw$part
    return 0
}

# Set `file` to where hosts that refused are remembered. Only on the machine Claritty runs on.
function _claritty_remote_file {
    builtin emulate -L zsh
    file=${XDG_STATE_HOME:-${HOME-}/.local/state}/claritty/remote-refused
    [[ -z ${_claritty_carry-} && ${CLARITTY_SCOPES_REMOTE_REMEMBER-} != 0 && $file == /* ]]
}

# Whether host $1, as `user@address:port`, refused before.
function _claritty_remote_has_failed {
    builtin emulate -L zsh
    builtin local file now= time name line=$'\n'
    [[ $line${_claritty_remote_failed-} != *"$line$1$line"* ]] || return 0
    _claritty_remote_file && [[ -f $file && -r $file ]] || return 1
    while builtin read -r time name; do
        [[ $name == "$1" && $time == [1-9]* && $time != *[!0-9]* ]] || continue
        now=${now:-$(command date +%s)}
        # For 30 days.
        (( now - time >= 2592000 )) || return 0
    done <"$file"
    return 1
}

# Remember that host $1 refused.
function _claritty_remote_remember {
    builtin emulate -L zsh
    builtin local file now time name lines= count=0 line=$'\n'
    [[ $1 != *[[:space:]]* ]] || return 0
    _claritty_remote_failed+=$1$line
    _claritty_remote_file || return 0
    now=$(command date +%s)
    if [[ -f $file && -r $file ]]; then
        while builtin read -r time name; do
            [[ $name != "$1" && $time == [1-9]* && $time != *[!0-9]* ]] || continue
            (( now - time < 2592000 )) || continue
            lines+="$time $name$line"
            (( ++count < 200 )) || lines=${lines#*"$line"}
        done <"$file"
    fi
    (
        builtin umask 077
        command mkdir -p -- "${file%/*}" \
            && builtin printf '%s%s %s\n' "$lines" "$now" "$1" >"$file.$$" \
            && command mv -f -- "$file.$$" "$file"
    ) 2>/dev/null
    return 0
}

function _claritty_wrap_ssh {
    builtin emulate -L zsh
    builtin local host= config key value ret id argument
    builtin local address= user= port= via= alive= control= permit= local_command= remote_command=
    builtin local tty= session= fork= pending= started= _claritty_remote_key=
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
    started=$SECONDS
    command ssh "${added[@]}" "${_claritty_bootstrap_options[@]}" "$@" \
        "${_claritty_bootstrap_command[@]}"
    ret=$?
    if (( ${#_claritty_bootstrap_command[@]} )) \
        && _claritty_remote_was_refused "$id" $ret $(( SECONDS - started )) "$@"; then
        builtin printf 'claritty: %s did not accept the shell integration, connecting plainly (add it to scopes.remote_exclude to skip this)\n' "$host"
        command ssh "${added[@]}" "$@"
        ret=$?
    fi
    _claritty_scope_exit "$id" $ret connection
    return $ret
}

# Set `assignments` to the variables which load the integration into an interactive shell called $1
# that is started by another program, for scope `id`.
function _claritty_nested_env {
    builtin emulate -L zsh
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
    builtin emulate -L zsh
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
    builtin emulate -L zsh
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
    builtin emulate -L zsh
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
    builtin emulate -L zsh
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
    builtin emulate -L zsh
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

# Whether the arguments are an interactive shell and nothing else.
function _claritty_is_shell {
    builtin emulate -L zsh
    case ${1##*/} in
        sh|ash|bash|dash|fish|ksh|mksh|zsh) ;;
        *) return 1 ;;
    esac
    while (( $# > 1 )); do
        builtin shift
        case $1 in
            -i|-l|-il|-li|--interactive|--login) ;;
            *) return 1 ;;
        esac
    done
}

# What a shell in a container is started with, in the shell itself: $0 is its name, $1 the identifier of
# the scope, $2 what to call it in the prompt, or `/NAME` to go behind that of the host, and the
# rest are its options. Nothing is written there. The prompt does all of the reporting, as that is the only thing sh has (docs/containers.md).
# Without a single quote in it.
_claritty_contained_script='i=$1 n=$2; shift 2
e=$(printf "\033") b=$(printf "\007") h=$(uname -n 2>/dev/null) u="#" o= c= t="&starts=0"
h=${h:-$HOSTNAME}
case $n in *[!A-Za-z0-9/._-]* | "" | /*) n=$h${n%%[!A-Za-z0-9/._-]*} ;; esac
[ "$(id -u 2>/dev/null)" = 0 ] || u="$"
p="$e]133;P;k=scope;here=id=$i&shell=${0##*/}"
case $HOME in *[!A-Za-z0-9/._-]*) d= ;; *) d="$e]133;P;k=e;env=home=$HOME$b" ;; esac
case ${BASH_VERSION:+bash}$(readlink /proc/$$/exe 2>/dev/null) in
bash*) o="\\[" c="\\]"
case $BASH_VERSION in [1-3].* | 4.[0-3].*) ;; *) t=; export PS0="$e]133;C$b" ;; esac ;;
*busybox*) o="\\[" c="\\]" ;;
*) [ -z "$BB_ASH_VERSION" ] || o="\\[" c="\\]" ;;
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

# Have the shell in a container report its prompts. $1 is the scope, $2 how many of the last arguments are
# the shell and its options, $3 the name patterns are for, $4 is for $2 of that script. Sets
# `contained` to the rest of the arguments, with that.
function _claritty_contain {
    builtin emulate -L zsh
    builtin local id=$1 name=$3 more=$4
    builtin local -i count=$2
    builtin shift 4
    contained=("$@")
    [[ ${CLARITTY_SCOPES_CONTAINERS-} == 1 ]] && (( count > 0 )) || return 0
    ! _claritty_matches "$name" "${CLARITTY_SCOPES_CONTAINER_EXCLUDE-}" || return 0
    count=$(( $# - count + 1 ))
    builtin local shell=${@:$count:1}
    case ${shell##*/} in sh|ash|bash|dash) ;; *) return 0 ;; esac
    contained=("${@:1:$count}" -c "$_claritty_contained_script" "$shell" "$id" "$more")
    (( count == $# )) || contained+=("${@:$(( count + 1 ))}")
}

# Find where kubectl opens a shell. Sets `pod`, `container`, `context`, `namespace`, `config`,
# and `count` to the number of arguments for the shell if it is known to be one. Fails if it does
# something else.
function _claritty_kubectl_parse {
    builtin emulate -L zsh
    builtin local mode= flag flags value stdin=0 tty=0
    pod= container= context= namespace= config= count=0
    while (( $# )); do
        flags= flag= value=
        case $1 in
            --) builtin shift; count=$#; break ;;
            --*=*) flag=${1%%=*} value=${1#*=} ;;
            --help) return 1 ;;
            --stdin|--tty) flag=$1 value=true ;;
            --quiet|--insecure-skip-tls-verify|--match-server-version|--warnings-as-errors) ;;
            --disable-compression|--arguments-only|--attach|--replace|--same-node) ;;
            --share-processes|--keep-*) ;;
            --*)
                (( $# > 1 )) || return 1
                flag=$1 value=$2
                builtin shift
                ;;
            -?*) flags=${1#-} ;;
            *)
                if [[ -z $mode ]]; then
                    [[ $1 == exec || $1 == debug || $1 == attach ]] || return 1
                    mode=$1
                elif [[ -z $pod ]]; then
                    pod=$1
                else
                    # A command, the way it used to be written.
                    break
                fi
                ;;
        esac
        while [[ -n $flags ]]; do
            flag=${flags:0:1}
            flags=${flags:1}
            case $flag in
                i) stdin=1 ;;
                t) tty=1 ;;
                h) return 1 ;;
                [cfnslv])
                    value=${flags#=} flags=
                    if [[ -z $value ]]; then
                        (( $# > 1 )) || return 1
                        value=$2
                        builtin shift
                    fi
                    ;;
            esac
        done
        case $flag in
            --stdin) [[ $value == false ]] || stdin=1 ;;
            --tty) [[ $value == false ]] || tty=1 ;;
            n|--namespace) namespace=$value ;;
            c|--container) container=$value ;;
            --context) context=$value ;;
            --kubeconfig) config=$value ;;
        esac
        builtin shift
    done
    [[ -n $pod ]] && (( stdin && tty )) || return 1
    pod=${pod#pod/}
    pod=${pod#pods/}
    [[ $mode == exec ]] || count=0
    case $mode in
        exec) _claritty_is_shell "$@" ;;
        *) (( ! $# )) || _claritty_is_shell "$@" ;;
    esac
}

# Read the current context from the configuration $1 of kubectl, or the usual one.
function _claritty_kube_read {
    builtin emulate -L zsh
    [[ -z $1 ]] || builtin local KUBECONFIG=$1
    _claritty_kube
}

function _claritty_wrap_kubectl {
    builtin emulate -L zsh
    builtin local pod container context namespace config count id ret
    builtin local -a contained
    if [[ ! -t 0 || ! -t 1 ]] || ! _claritty_kubectl_parse "$@"; then
        command kubectl "$@"
        return
    fi

    _claritty_kube_read "$config"
    context=${context:-$_claritty_kube_context}
    [[ $context != "$_claritty_kube_context" ]] || namespace=${namespace:-$_claritty_kube_namespace}
    _claritty_new_id
    _claritty_scope_enter "$id" kube pod "$pod" container "$container" ns "$namespace" context "$context"
    _claritty_contain "$id" "$count" "$context" "${container:+/$container}" "$@"
    command kubectl "${contained[@]}"
    ret=$?
    _claritty_scope_exit "$id" $ret
    return $ret
}

# Find the container docker or podman opens a shell in. Sets `container` and `user`, and
# `count` like for kubectl. Fails if they do something else.
function _claritty_docker_parse {
    builtin emulate -L zsh
    builtin local mode= flag flags value entry= name= stdin=0 tty=0
    container= user= count=0
    while (( $# )); do
        flags= flag= value=
        case $1 in
            --*=*) flag=${1%%=*} value=${1#*=} ;;
            --help|--version|--detach) return 1 ;;
            --interactive|--tty) flag=$1 value=true ;;
            --debug|--tls|--tlsverify|--remote|--privileged|--rm|--init|--read-only|--publish-all) ;;
            --no-healthcheck|--oom-kill-disable|--sig-proxy|--disable-content-trust|--quiet) ;;
            --replace|--no-hosts|--no-hostname|--rmi|--env-host|--http-proxy|--passwd) ;;
            --read-only-tmpfs|--tls-verify|--use-api-socket) ;;
            --*)
                (( $# > 1 )) || return 1
                flag=$1 value=$2
                builtin shift
                ;;
            -?*) flags=${1#-} ;;
            *)
                if [[ -n $mode ]]; then
                    container=$1
                    builtin shift
                    break
                elif [[ $1 == exec || $1 == run ]]; then
                    mode=$1
                elif [[ $1 != container ]]; then
                    return 1
                fi
                ;;
        esac
        while [[ -n $flags ]]; do
            flag=${flags:0:1}
            flags=${flags:1}
            case $flag in
                i) stdin=1 ;;
                t) tty=1 ;;
                [PqDr]) ;;
                [aceHhlmpuvw])
                    value=${flags#=} flags=
                    if [[ -z $value ]]; then
                        (( $# > 1 )) || return 1
                        value=$2
                        builtin shift
                    fi
                    ;;
                *) return 1 ;;
            esac
        done
        case $flag in
            --interactive) [[ $value == false ]] || stdin=1 ;;
            --tty) [[ $value == false ]] || tty=1 ;;
            --detach) [[ $value == false ]] || return 1 ;;
            u|--user) user=${value%%:*} ;;
            --name) name=$value ;;
            --entrypoint) entry=$value ;;
        esac
        builtin shift
    done
    [[ -n $container ]] && (( stdin && tty )) || return 1
    container=${name:-$container}
    # The command line of `run` stays with the container.
    [[ $mode != exec ]] || count=$#
    if [[ -n $entry ]]; then
        _claritty_is_shell "$entry" "$@"
    elif [[ $mode == exec ]] || (( $# )); then
        _claritty_is_shell "$@"
    fi
}

# $1 is `docker` or `podman`.
function _claritty_wrap_docker {
    builtin emulate -L zsh
    builtin local program=$1 container user count id ret
    builtin local -a contained
    builtin shift
    if [[ ! -t 0 || ! -t 1 ]] || ! _claritty_docker_parse "$@"; then
        command "$program" "$@"
        return
    fi

    _claritty_new_id
    _claritty_scope_enter "$id" docker name "$program" container "$container" user "$user"
    _claritty_contain "$id" "$count" "$container" "$container" "$@"
    command "$program" "${contained[@]}"
    ret=$?
    _claritty_scope_exit "$id" $ret
    return $ret
}

# Find the `user` that su starts a shell for. Fails if it runs something else.
function _claritty_su_parse {
    builtin emulate -L zsh
    user=
    while (( $# )); do
        case $1 in
            -|-l|--login|-m|-p|--preserve-environment|-P|--pty|--shell=*|--group=*|--supp-group=*) ;;
            -lp|-pl|-lP|-Pl) ;;
            -s|--shell|-g|--group|-G|--supp-group|-w|--whitelist-environment)
                (( $# > 1 )) || return 1
                builtin shift
                ;;
            -*) return 1 ;;
            *)
                [[ -z $user ]] || return 1
                user=$1
                ;;
        esac
        builtin shift
    done
    user=${user:-root}
}

# Find the `user` that sudo starts a shell for. Fails if it runs something else.
function _claritty_sudo_parse {
    builtin emulate -L zsh
    builtin local flags flag value login=0
    user=
    while (( $# )); do
        flags=
        case $1 in
            --) builtin shift; break ;;
            --login|--shell) login=1 ;;
            --user=*) user=${1#*=} ;;
            --preserve-env|--preserve-env=*|--non-interactive|--stdin|--set-home|--askpass) ;;
            --preserve-groups|--reset-timestamp|--bell) ;;
            --group=*|--host=*|--prompt=*|--chdir=*|--chroot=*|--close-from=*|--command-timeout=*) ;;
            --role=*|--type=*) ;;
            --user)
                (( $# > 1 )) || return 1
                user=$2
                builtin shift
                ;;
            --group|--host|--prompt|--chdir|--chroot|--close-from|--command-timeout|--role|--type)
                (( $# > 1 )) || return 1
                builtin shift
                ;;
            -?*) flags=${1#-} ;;
            *=*) ;;
            *) break ;;
        esac
        while [[ -n $flags ]]; do
            flag=${flags:0:1}
            flags=${flags:1}
            case $flag in
                i|s) login=1 ;;
                [ABEHkNnPS]) ;;
                [CDghpRrTtu])
                    value=$flags flags=
                    if [[ -z $value ]]; then
                        (( $# > 1 )) || return 1
                        value=$2
                        builtin shift
                    fi
                    [[ $flag != u ]] || user=$value
                    ;;
                # Things like a list or an editor.
                *) return 1 ;;
            esac
        done
        builtin shift
    done
    user=${user:-root}
    if (( ! $# )); then
        (( login ))
    elif (( login )); then
        return 1
    elif [[ ${1##*/} == su ]]; then
        builtin shift
        _claritty_su_parse "$@"
    else
        _claritty_is_shell "$@"
    fi
}

# $1 is `sudo` or `su`. The other user may not have the integration, and sudo drops the environment, so
# this does not try to load it.
function _claritty_wrap_sudo {
    builtin emulate -L zsh
    builtin local program=$1 user id ret
    builtin shift
    if [[ ! -t 0 || ! -t 1 ]] || ! _claritty_${program}_parse "$@"; then
        command "$program" "$@"
        return
    fi

    _claritty_new_id
    _claritty_scope_enter "$id" "$program" user "$user"
    command "$program" "$@"
    ret=$?
    _claritty_scope_exit "$id" $ret
    return $ret
}

# Find the destination of mosh. Sets `host` and `user`. Fails if it runs a command there.
function _claritty_mosh_parse {
    builtin emulate -L zsh
    host= user=
    while (( $# )); do
        case $1 in
            --) ;;
            --help|--version|-h) return 1 ;;
            --client|--server|--ssh|--predict|--port|--family|--bind-server|--experimental-remote-ip|-p)
                (( $# > 1 )) || return 1
                builtin shift
                ;;
            -*) ;;
            *)
                [[ -z $host ]] || return 1
                host=$1
                ;;
        esac
        builtin shift
    done
    [[ $host != *@* ]] || user=${host%@*}
    host=${host##*@}
    [[ -n $host ]]
}

function _claritty_wrap_mosh {
    builtin emulate -L zsh
    builtin local host user id ret
    if [[ ! -t 0 || ! -t 1 ]] || ! _claritty_mosh_parse "$@" \
        || _claritty_matches "$host" "${CLARITTY_SCOPES_SSH_EXCLUDE-}"; then
        command mosh "$@"
        return
    fi

    _claritty_new_id
    # What it shows comes from a terminal of its own, without any marks.
    _claritty_scope_enter "$id" ssh host "$host" user "$user" si 0
    command mosh "$@"
    ret=$?
    _claritty_scope_exit "$id" $ret
    return $ret
}

# Put the wrappers in place, except for functions there are already. Runs at the first prompt, when
# the startup files had their turn.
function _claritty_install_wrappers {
    builtin emulate -L zsh
    builtin local name what
    _claritty_wrapped=1
    [[ ${CLARITTY_SCOPES-} != 0 && ${TERM-} != tmux* && ${TERM-} != screen* ]] || return 0
    for name in ssh mosh nix-shell nix kubectl docker podman sudo su bash zsh fish; do
        case $name in
            bash|zsh|fish) what=shell ;;
            nix*) what=nix ;;
            mosh) what=ssh ;;
            podman) what=docker ;;
            su) what=sudo ;;
            *) what=$name ;;
        esac
        [[ " ${CLARITTY_SCOPES_WRAP-ssh nix kubectl docker sudo shell} " == *" $what "* ]] || continue
        _claritty_is_free "$name" || continue
        case $name in
            bash|zsh|fish) what="_claritty_wrap_shell $name" ;;
            nix-shell) what=_claritty_wrap_nix_shell ;;
            docker|podman) what="_claritty_wrap_docker $name" ;;
            sudo|su) what="_claritty_wrap_sudo $name" ;;
            *) what=_claritty_wrap_$name ;;
        esac
        builtin eval "function $name { $what \"\$@\"; }"
    done
}
# --- Production: asking before a risky command runs -------------------------------------------
#
# When Enter is pressed the terminal is asked about the line, see docs/production.md. What is
# production and what is risky is up to the terminal. CLARITTY_PRODUCTION only says when asking is
# worth it: 1 always, 2 for lines about other places, 3 until an answer told which of these it is.

# Set `level` to what CLARITTY_PRODUCTION is for host $1 with the address $2 and the user $3. The
# patterns do not leave the machine Claritty runs on.
function _claritty_guard_level {
    builtin local -l host="$1" address="$2" user="$3"
    level=3
    [[ -n ${CLARITTY_PRODUCTION_HOSTS-} && -n $host ]] || return 0
    for host in "$host" "$address" "$user@$host" "$user@$address"; do
        level=1
        ! _claritty_matches "$host" "$CLARITTY_PRODUCTION_HOSTS" || return 0
    done
    level=2
}

# Find out when to ask at the next prompt.
function _claritty_guard_update {
    builtin local -l context="$_claritty_kube_context"
    case ${CLARITTY_PRODUCTION-} in
        1|2|3) _claritty_guarding=$CLARITTY_PRODUCTION ;;
        *) _claritty_guarding=0 ;;
    esac
    (( _claritty_guarding > 1 )) || return 0
    if [[ -n ${CLARITTY_PRODUCTION_CONTEXTS-} ]]; then
        if [[ -n $context ]] && _claritty_matches "$context" "$CLARITTY_PRODUCTION_CONTEXTS"; then
            _claritty_guarding=1
        fi
    elif [[ $context == "$_claritty_guard_context" ]]; then
        _claritty_guarding=${_claritty_guard_known:-$_claritty_guarding}
    else
        _claritty_guarding=3
    fi
}

# Whether to ask about line $1, with $2 being what its alias stands for.
function _claritty_guard_wants {
    [[ $1 == *[![:space:]]* ]] || return 1
    case $_claritty_guarding in
        1|3) return 0 ;;
        2) [[ "$1 $2" == *ssh* || "$1 $2" == *mosh* || "$1 $2" == *context* ]] ;;
        *) return 1 ;;
    esac
}

# Whether there is a word in $1 or $2 that calls for care. Only for when there is no answer.
function _claritty_guard_suspects {
    builtin local word
    builtin local -l text=" $1 $2 "
    for word in rm dd mkfs shred wipefs fdisk parted kubectl helm terraform tofu systemctl service \
        shutdown reboot poweroff halt kill pkill killall drop truncate delete destroy; do
        [[ $text != *[![:alpha:]]${word}[![:alpha:]]* ]] || return 0
    done
    return 1
}

# Take the answer in `_claritty_fields` apart: `verdict`, and whether this is `production`.
function _claritty_guard_answer {
    [[ -n $_claritty_fields ]] || return 0
    verdict=$(( _claritty_fields / 65536 )) production=$(( _claritty_fields % 256 ))
}

# Whether line $1 may run, by the answer in `verdict` and `production`. $2 is as above. The answer to
# a question that somebody else asked before may say that the line was confirmed.
function _claritty_guard_allows {
    builtin local held="$_claritty_held"
    builtin local -l context="$_claritty_kube_context"
    _claritty_held= _claritty_guard_confirmed=0
    if [[ -n $production ]]; then
        _claritty_guard_context=$context _claritty_guard_known=$(( 2 - production ))
    fi
    [[ $verdict != 0 ]] || return 0
    if [[ $verdict != 1 && $held == "$1" ]]; then
        _claritty_guard_confirmed=1
        return 0
    fi
    if [[ -z $verdict ]]; then
        if ! _claritty_guard_suspects "$1" "$2"; then
            builtin printf '\e]133;P;k=guard;late=run\a'
            return 0
        fi
        builtin printf '\e]133;P;k=guard;late=held\a'
    fi
    _claritty_held=$1
    return 1
}

# --- End of the common part -------------------------------------------------------------------

# In place of the widgets that accept a line: ask the terminal about it first if that is called for.
function _claritty_guard_enter {
    builtin local aliases_on=0
    [[ -o aliases ]] && aliases_on=1
    builtin emulate -L zsh
    builtin local verdict= production= text=$PREBUFFER$BUFFER REPLY=
    # Not in `vared` or `select`, nor for lines a command reads.
    if [[ $CONTEXT == (start|cont) ]] && (( _claritty_state == 1 && _claritty_guarding )); then
        # What was confirmed before the last line of several.
        [[ -z $PREBUFFER ]] || text=${text#"$_claritty_pending"}
        (( ! aliases_on )) || _claritty_alias "$text"
        builtin local expansion=$REPLY
        _claritty_guard_confirmed=0
        if ! _claritty_guard_wants "$text" "$expansion"; then
            _claritty_held=
        else
            _claritty_guard_ask "$text" "$expansion"
            _claritty_guard_allows "$text" "$expansion" || return 0
            (( ! _claritty_guard_confirmed )) || _claritty_pending=$PREBUFFER$BUFFER
        fi
    fi
    # Plugins call it by names of their own, with this at the end.
    for text in accept-and-hold accept-and-infer-next-history accept-line-and-down-history accept-line; do
        [[ $WIDGET != *$text ]] || break
    done
    builtin zle _claritty_$text -- "$@"
}

# Ask about line $1, which starts with an alias for $2. Sets `verdict` and `production`, unless there is
# no answer in time.
function _claritty_guard_ask {
    builtin emulate -L zsh -o extended_glob
    builtin local nonce=$RANDOM question=long REPLY _claritty_fields= _claritty_typed=
    if (( ${#1} <= 4096 )); then
        _claritty_encode "$1"
        # Characters may have several bytes.
        (( ${#REPLY} > 12288 )) || question=line=$REPLY
        if [[ -n $2 ]]; then
            _claritty_encode "$2"
            question+=";alias_url=$REPLY"
        fi
    fi
    builtin print -rn -- $'\e]133;P;k=guard;n='"$nonce;$question"$'\a'
    # There is nothing on the standard input of a widget.
    _claritty_read_report $nonce 3 0.3 <$TTY
    _claritty_guard_answer
    # Keys that came before the answer.
    [[ -z $_claritty_typed ]] || builtin zle -U -- "$_claritty_typed"
}

# Runs once, at the first prompt. Plugins that wrap these widgets later still get here.
function _claritty_bind_enter {
    [[ -o zle ]] && builtin zmodload zsh/zle zsh/zleparameter 2>/dev/null || return 0
    builtin emulate -L zsh
    builtin local widget keymap
    for widget in accept-line accept-and-hold accept-and-infer-next-history accept-line-and-down-history; do
        [[ -n ${widgets[$widget]-} ]] || continue
        builtin zle -A $widget _claritty_$widget && builtin zle -N $widget _claritty_guard_enter || continue
        _claritty_guards='&guard=1'
    done
    _claritty_report_scope
}

# Report the end of the last command.
function _claritty_finish_command {
    builtin emulate -L zsh
    if (( _claritty_state == 2 )); then
        builtin print -rn -- $'\e]133;D;'"$_claritty_status"$'\a'
    elif (( _claritty_state == 1 )); then
        # The prompt is redrawn without a command having run (empty line, Ctrl+C).
        builtin print -rn -- $'\e]133;D\a'
    fi
    _claritty_state=1
}

function _claritty_precmd {
    builtin local ret=$?
    _claritty_status=$ret
    # First, so that what follows is not taken for something from a shell that is gone.
    _claritty_report_scope
    _claritty_finish_command
    _claritty_report_cwd
    _claritty_report_environment
    _claritty_guard_update
    _claritty_pending= _claritty_held=
    if (( _claritty_guarding )) && [[ -z ${_claritty_enter_bound-} ]]; then
        builtin typeset -g _claritty_enter_bound=1
        _claritty_bind_enter
    fi
    _claritty_mark_prompts
    _claritty_install_widgets
    (( _claritty_wrapped )) || _claritty_install_wrappers
    builtin emulate -L zsh

    # Stay the last precmd hook: this one has to see the PS1 that prompt themes leave behind.
    # zsh restores $? for every precmd function, so being last does not cost the exit status,
    # and it iterates over a copy of the array, so rearranging it here is safe.
    if [[ ${precmd_functions[-1]-} != _claritty_precmd ]]; then
        precmd_functions=(${precmd_functions:#_claritty_precmd} _claritty_precmd)
        # The hooks added after this one still run after it this time (at least at the first
        # prompt) and may drop the marks from PS1. Look at that again once they are done, and
        # announce the prompt here as well in case that does not work; seeing its start twice
        # is harmless.
        builtin print -rn -- $'\e]133;A\a'
        # The line editor is only loaded for the first prompt, unless something needed it before.
        if _claritty_load_hook_widgets; then
            add-zle-hook-widget line-init _claritty_line_init 2>/dev/null
        fi
    fi
}

function _claritty_preexec {
    builtin local aliases_on=0
    [[ -o aliases ]] && aliases_on=1
    builtin emulate -L zsh
    # $1 is the line as typed; it is empty when the history mechanism is off, $3 is not.
    builtin local REPLY line=${1:-$3} mark
    _claritty_encode "$line"
    mark="133;C;cmdline_url=$REPLY"
    if (( aliases_on )); then
        _claritty_alias "$line"
        if [[ -n $REPLY ]]; then
            _claritty_encode "$REPLY"
            mark+=";alias_url=$REPLY"
        fi
    fi
    builtin print -rn -- $'\e]'"$mark"$'\a'
    _claritty_state=2

    # Clearing the screen takes the context rows along. $3 has aliases expanded.
    builtin setopt extended_glob
    if (( ${#3} < 1000 )) && [[ $3 == (|*[\;\&\|$'\n'])[[:space:]]#(clear|reset|tput[[:space:]]##(clear|reset))(|[[:space:]\;\&\|]*) ]]; then
        _claritty_context=
    fi

    # Stay the last preexec hook, so the output mark is sent right before the command runs.
    if [[ ${preexec_functions[-1]-} != _claritty_preexec ]]; then
        preexec_functions=(${preexec_functions:#_claritty_preexec} _claritty_preexec)
    fi
}

() {
    builtin emulate -L zsh
    builtin typeset -ga precmd_functions preexec_functions chpwd_functions
    precmd_functions=(${precmd_functions:#_claritty_precmd} _claritty_precmd)
    preexec_functions=(${preexec_functions:#_claritty_preexec} _claritty_preexec)
    chpwd_functions=(${chpwd_functions:#_claritty_report_cwd} _claritty_report_cwd)
}
