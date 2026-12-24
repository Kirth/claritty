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
    [[ -z ${KUBECONFIG-} ]] || report+=${report:+&}kubeconfig=1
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
        (( ! _claritty_status )) || color=${CLARITTY_PROMPT_ERROR-}
        [[ $color == [0-9\;]## ]] || color=$(( _claritty_status ? 31 : 36 ))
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
    (( _claritty_managed )) || [[ -n $_claritty_context ]] || return 0
    _claritty_load_hook_widgets || return 0
    builtin emulate -L zsh
    if [[ -n $_claritty_context && ${widgets[clear-screen]-} == builtin ]]; then
        builtin zle -N clear-screen _claritty_clear_screen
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
    builtin local hook
    for hook in line-finish line-pre-redraw; do
        [[ ${widgets[zle-$hook]-} != user:azhw:* ]] || continue
        add-zle-hook-widget $hook _claritty_keep_prompt 2>/dev/null
    done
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
    _claritty_finish_command
    _claritty_report_cwd
    _claritty_report_environment
    _claritty_mark_prompts
    _claritty_install_widgets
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
