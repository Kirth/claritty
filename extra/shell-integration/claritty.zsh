# Claritty shell integration for zsh.
#
# Reports prompts, commands, exit statuses and the working directory to the terminal with
# OSC 133 and OSC 7. Claritty loads this file automatically for the zsh it starts. To use it
# elsewhere (on a remote host over ssh, inside tmux), source it from ~/.zshrc:
#
#     [[ -r ~/.claritty.zsh ]] && source ~/.claritty.zsh
#
# Loading it more than once is harmless. Set CLARITTY_SHELL_INTEGRATION=0 to disable it.

[[ -o interactive ]] || return 0
[[ ${TERM-} != dumb && ${CLARITTY_SHELL_INTEGRATION-} != 0 ]] || return 0
(( ! ${+_claritty_loaded} )) || return 0
builtin typeset -g _claritty_loaded=1

# 0: no prompt shown yet, 1: at the prompt, 2: a command is running.
builtin typeset -gi _claritty_state=0
builtin typeset -g _claritty_mark_a=$'%{\e]133;A\a%}' _claritty_mark_b=$'%{\e]133;B\a%}'
builtin typeset -g _claritty_right_start=$'%{\e]133;P;k=r\a%}'
builtin typeset -g _claritty_right_end=$'%{\e]133;P;k=r;end\a%}'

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

# Add the marks to the prompts, where they are missing.
function _claritty_mark_prompts {
    [[ -o prompt_percent ]] || return 0
    builtin emulate -L zsh

    # The prompt start and end marks live in PS1, so they land after PROMPT_SP and on the row
    # the prompt is drawn on. Prompt themes rebuild PS1 in their own precmd, which runs before
    # _claritty_precmd, so the marks are added back when they are missing.
    if [[ $PS1 != *$_claritty_mark_b* ]]; then
        PS1=$_claritty_mark_a$PS1$_claritty_mark_b
    fi

    # zsh draws the right prompt after PS1, and again whenever input made room for it. The marks
    # around it tell it from input. RPS1 and RPROMPT share their value, but the one that was never
    # assigned reads as empty.
    builtin local right=${RPS1:-$RPROMPT}
    if [[ -n $right && $right != "$_claritty_right_start"*"$_claritty_right_end" ]]; then
        right=${right//"$_claritty_right_start"/}
        RPS1=$_claritty_right_start${right//"$_claritty_right_end"/}$_claritty_right_end
    fi
}

# Line editor hook for a single prompt, used when _claritty_precmd was not the last precmd hook.
# Draw the prompt again if a later one dropped the marks. The next time there is none: some themes
# make themselves the last hook in every precmd, but by now they had their turn.
function _claritty_line_init {
    add-zle-hook-widget -d line-init _claritty_line_init
    precmd_functions=(${precmd_functions:#_claritty_precmd} _claritty_precmd)
    if [[ $PS1 != *$_claritty_mark_b* ]]; then
        _claritty_mark_prompts
        builtin zle .reset-prompt
    fi
}

function _claritty_precmd {
    builtin local ret=$?
    _claritty_mark_prompts
    builtin emulate -L zsh

    if (( _claritty_state == 2 )); then
        builtin print -rn -- $'\e]133;D;'"$ret"$'\a'
    elif (( _claritty_state == 1 )); then
        # The prompt is redrawn without a command having run (empty line, Ctrl+C).
        builtin print -rn -- $'\e]133;D\a'
    fi
    _claritty_state=1

    _claritty_report_cwd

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
        if [[ -o zle ]] && builtin zmodload zsh/zle 2>/dev/null \
            && builtin autoload -Uz +X add-zle-hook-widget 2>/dev/null; then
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
