# claritty remote bootstrap
# Loads the shell integration of Claritty on another host, second part. See docs/remote-integration.md.
#
# Evaluated by stage0.sh in any POSIX sh, with $1 = the compressed text this came in, and $2 = variables as
# `NAME=percent-encoded&...`. Coming to the end of this always means that stage0.sh starts a plain login
# shell, so every step may simply give up. Claritty puts the quoted contents of a file in place of each
# @NAME@. Indentation and lines that are nothing but a comment are dropped, but for the first one, which
# stage0.sh looks for. The same goes for the scripts, so none of them may have a string where that matters.

_cl_file() { case $1 in
    stage0) printf %s @STAGE0@ ;;
    zshenv) printf %s @ZSHENV@ ;;
    # In this order so that what these two have in common is close enough together to be compressed.
    bash1) printf %s @BASH1@ ;;
    zsh1) printf %s @ZSH1@ ;;
    bash2) printf %s @BASH2@ ;;
    zsh2) printf %s @ZSH2@ ;;
    bash3) printf %s @BASH3@ ;;
    zsh3) printf %s @ZSH3@ ;;
    *) _cl_file "${1}1" && _cl_file "${1}2" && _cl_file "${1}3" ;;
esac; }

# Percent-decode $1 into _cl_v. Only used for short values.
_cl_decode() {
    _cl_v= _cl_r=$1
    while :; do
        case $_cl_r in
            *%*) _cl_v=$_cl_v${_cl_r%%\%*}; _cl_r=${_cl_r#*%} ;;
            *) _cl_v=$_cl_v$_cl_r; return ;;
        esac
        _cl_h=${_cl_r%"${_cl_r#??}"}; _cl_r=${_cl_r#??}
        case $_cl_h in [0-9A-F][0-9A-F]) ;; *) _cl_v=; return ;; esac
        _cl_v=$_cl_v$(printf "\\$(printf %03o "0x$_cl_h")")
    done
}

# Each is exported as CLARITTY_<name>, if it is one of those the scripts know.
_cl_vars() {
    _cl_l=$1
    while [ -n "$_cl_l" ]; do
        _cl_p=${_cl_l%%&*}
        case $_cl_l in *\&*) _cl_l=${_cl_l#*&} ;; *) _cl_l= ;; esac
        _cl_n=${_cl_p%%=*}
        case $_cl_n in
            *[!A-Z_]*) ;;
            SCOPE) CLARITTY_SI_SCOPE=${_cl_p#*=}; export CLARITTY_SI_SCOPE ;;
            PROMPT | PROMPT_* | CONTEXT_ROWS | SCOPES | SCOPES_* | PRODUCTION)
                _cl_decode "${_cl_p#*=}"; export "CLARITTY_$_cl_n=$_cl_v" ;;
        esac
    done
}

# What sshd and pam_motd do not print when there is a command. Roughly: the first motd that exists,
# after Debian's dynamic one, and the drop-in directories.
_cl_motd() {
    [ "${CLARITTY_SCOPES_REMOTE_MOTD-}" != 0 ] && [ ! -e "$HOME/.hushlogin" ] || return 0
    for _cl_f in /run/motd.dynamic; do [ ! -s $_cl_f ] || cat $_cl_f; done
    for _cl_f in /etc/motd /run/motd /usr/lib/motd; do
        [ -r $_cl_f ] || continue
        [ /run/motd.dynamic -ef $_cl_f ] 2>/dev/null || cat $_cl_f; break
    done
    for _cl_f in /etc/motd.d/* /run/motd.d/* /usr/lib/motd.d/*; do
        if [ -f "$_cl_f" ] && [ -r "$_cl_f" ]; then cat "$_cl_f"; fi
    done
}

# A new private directory in _cl_d. mkdir fails for anything that already exists, symlinks included,
# so a prepared path is never used, and mktemp is not required.
_cl_dir() {
    _cl_d=
    for _cl_b in "${XDG_RUNTIME_DIR:-}" /tmp /dev/shm /var/tmp; do
        case $_cl_b in /*) ;; *) continue ;; esac
        [ -d "$_cl_b" ] && [ -w "$_cl_b" ] || continue
        # Left behind by a shell that never got to read them. Live ones are seconds old.
        find "$_cl_b" -maxdepth 1 -name "claritty-ssh.*" -type d -user "$(id -u)" -mtime +0 \
            -exec rm -rf {} + 2>/dev/null
        _cl_d=$(mktemp -d "$_cl_b/claritty-ssh.XXXXXXXXXX" 2>/dev/null) && [ -n "$_cl_d" ] || {
            _cl_d=$_cl_b/claritty-ssh.$$.$(date +%s)
            mkdir -m 700 "$_cl_d" 2>/dev/null || { _cl_d=; continue; }
        }
        # A full disk shows here.
        if "$@" 2>/dev/null; then return 0; fi
        rm -rf "$_cl_d"; _cl_d=
    done
    return 1
}
_cl_write_carry() { { _cl_file stage0 && printf "\n%s" "$_cl_blob"; } > "$_cl_d/carry"; }
_cl_write_bash() { _cl_file bash > "$_cl_d/claritty.bash" && _cl_write_carry; }
_cl_write_zsh() {
    mkdir "$_cl_d/zsh" && _cl_file zsh > "$_cl_d/claritty.zsh" \
        && _cl_file zshenv > "$_cl_d/zsh/.zshenv" && _cl_write_carry
}

# Tell the terminal that the session is there. $1: whether the integration is about to load.
_cl_ready() {
    printf '\033]133;P;k=scope;ready=id=%s&si=%s&shell=%s\007' "${CLARITTY_SI_SCOPE-}" "$1" "$_cl_name"
}

_cl_blob=$1
: "${SHELL:=$(sed -n "s/^$(id -un):.*://p" /etc/passwd 2>/dev/null)}"
: "${SHELL:=/bin/sh}"; export SHELL
_cl_name=${SHELL##*/}
_cl_vars "$2"
_cl_umask=$(umask); umask 077
_cl_t=$_cl_name; [ -t 0 ] && [ -t 1 ] || _cl_t= # Not interactive, so nothing would load it.
case $_cl_t in
    bash | zsh) _cl_dir _cl_write_$_cl_name || : ;;
    *) _cl_d= ;;
esac
umask "$_cl_umask"
if [ -n "$_cl_d" ]; then _cl_ready 1; else _cl_ready 0; fi
_cl_motd

if [ -n "$_cl_d" ]; then
    # The script deletes it as soon as it is loaded.
    export CLARITTY_SI_REMOTE_DIR="$_cl_d"
    # Ignored signals would stay ignored in the shell.
    trap - INT QUIT TSTP
    case $_cl_name in
        zsh)
            # The zsh that ran this command read ~/.zshenv, so a ZDOTDIR is most likely from there.
            # A login zsh would start without it and read ~/.zshenv.
            if [ -n "${ZDOTDIR-}" ] && [ ! -r "$HOME/.zshenv" ]; then
                export CLARITTY_SI_ZDOTDIR="$ZDOTDIR"
            fi
            export ZDOTDIR="$_cl_d/zsh"
            (exec -a x true) 2>/dev/null && exec -a -zsh "$SHELL"
            exec "$SHELL" -f -c 'exec -a -zsh "$0"' "$SHELL" ;;
        bash)
            if [ -n "${ENV+set}" ]; then export CLARITTY_SI_BASH_ENV="$ENV"; fi
            export ENV="$_cl_d/claritty.bash" CLARITTY_SI_BASH_INJECT=1
            if [ -z "${HISTFILE+set}" ]; then
                export HISTFILE="$HOME/.bash_history" CLARITTY_SI_BASH_UNEXPORT_HISTFILE=1
            fi
            (exec -a x true) 2>/dev/null && exec -a -bash "$SHELL" --posix
            exec "$SHELL" --norc --noprofile -c 'exec -a -bash "$0" --posix' "$SHELL" ;;
    esac
fi
