# Claritty shell integration for bash.
#
# Reports prompts, commands, exit statuses and the working directory to the terminal with
# OSC 133 and OSC 7. Claritty loads this file automatically for the bash it starts. To use it
# elsewhere (on a remote host over ssh, inside tmux), source it at the end of ~/.bashrc:
#
#     [[ -r ~/.claritty.bash ]] && source ~/.claritty.bash
#
# Loading it more than once is harmless. Set CLARITTY_SHELL_INTEGRATION=0 to disable it.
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

if [[ $- == *i* && ${TERM-} != dumb && ${CLARITTY_SHELL_INTEGRATION-} != 0 && -z ${_claritty_loaded-} ]]; then
    _claritty_loaded=1

    # 0: no prompt shown yet, 1: at the prompt, 2: a command is running.
    _claritty_state=0
    # Latest history entry while at the prompt, to tell whether a command became a new one.
    _claritty_last=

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

    # First in PROMPT_COMMAND. Returns the status it found, so hooks after it still see it.
    _claritty_prompt_begin() {
        local ret=$?
        if (( _claritty_full )); then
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

    # Last in PROMPT_COMMAND, so it sees the PS1 that prompt themes leave behind.
    _claritty_prompt_end() {
        local ret=$?
        _claritty_report_cwd
        if [[ $PS1 != *$'\e]133;B\a'* ]]; then
            PS1=$'\[\e]133;A\a\]'$PS1$'\[\e]133;B\a\]'
        fi
        if (( _claritty_full )); then
            _claritty_remember
            [[ ${PS0-} == *_claritty_* ]] || PS0+=$_claritty_ps0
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
elif [[ -n ${_claritty_loaded-} ]] && builtin declare -F _claritty_install >/dev/null; then
    # Loaded before. Startup files may have replaced PROMPT_COMMAND since, so make sure the
    # hooks are still there.
    _claritty_install
fi
