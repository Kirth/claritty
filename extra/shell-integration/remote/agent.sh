# claritty remote files
# Reads and writes files on another host for Claritty. See docs/remote-files.md.
#
# Runs in any POSIX sh, over a connection of its own that has no terminal. Nothing is installed: this
# comes on the command line. $1 is a number that starts the first answer, so that it is told apart from
# what the startup files of the user print.
#
# A request is one line of words: a verb, then its arguments. Everything but A-Z a-z 0-9 . _ / : + , = -
# is written as \0 and three octal digits in them, so any name is a word, and nothing of it is ever code.
# An answer is `ok N` and N bytes, or `no REASON`. There is one request at a time: what comes after
# its line is only sent once this asked for it with `ok 0`. So reading too much is not possible.
#
#   stat PATH...                    an answer for each
#   list DIR                        number of entries, at most 1001
#   dir MAX DIR                     what is in there, see _entries
#   ident PATH                      what is there, see _id
#   read MAX PATH                   ident, the contents, and ident again
#   stage TOKEN WHERE SIZE LIKE PATH    ok, then takes SIZE bytes into a new file, and answers with its ident
#   commit HOW KEY PIN PATH MODE    puts that file in place of PATH, if that is still what KEY says. HOW is
#                                   `rename` or `inplace`, KEY can be `none`, and MODE is only for that
#   drop TOKEN PATH                 deletes what an earlier connection left behind
#   kubectl MAX PROGRAM CONFIG get ARGUMENT...    what a cluster says. CONFIG is KUBECONFIG, or `-`
#   ping
#
# Lines that start with #@ are places where the tests put something in.

set -f; umask 077; LC_ALL=C; export LC_ALL; unset CDPATH; IFS=' 	
'
exec 2>/dev/null
trap '' PIPE

# Decode $1 into D.
_d() { D=$(printf '%bx' "$1"); D=${D%x}; }
_ok() { printf 'ok %s\n%s' "${#1}" "$1"; }
_no() { printf 'no %s\n' "$*"; }
_nl='
'

# Copy $1 bytes from the input.
if [ "$(printf abc | head -c 2)" = ab ]; then _take() { head -c "$1"; }
else _take() { [ "$1" = 0 ] || dd bs=1 count="$1"; }; fi

# The best way to tell contents apart.
_hash=
for _h in sha256sum 'shasum -a 256' 'sha256 -q' md5sum 'md5 -q' cksum; do
    # Of an empty input.
    case $(: | $_h) in
        e3b0c442*) _hash=sha256 ;;
        d41d8cd9*) _hash=md5 ;;
        '4294967295 0'*) _hash=cksum ;;
        *) continue ;;
    esac
    break
done
[ -n "$_hash" ] || _h=
#@tools
case $(stat -c %s /) in '' | *[!0-9]*) _stat=ls ;; *) _stat=stat ;; esac
case $(mv --help) in *--exchange*) _swap=1 ;; *) _swap=0 ;; esac
_ls='ls -1A'; ls -1AU / >/dev/null && _ls='ls -1AU'
#@setup

# Facts about $1: with -L about what a link leads to.
_facts() {
    if [ $_stat = stat ]; then
        stat ${2-} -c '%f %u %g %s %Y %i %d %h
%U
%G' -- "$1"
    else
        # No time, as its format depends on the system.
        set -- $(ls -ldn ${2-} -- "$1") "" "" "" "" ""
        [ -n "$1" ] && printf '%s %s %s %s 0 0 0 %s\n%s\n%s' "$1" "$3" "$4" "$5" "$2" "$3" "$4"
    fi
}

_do_stat() {
    for _a; do
        _d "$_a"
        if [ ! -e "$D" ] && [ ! -L "$D" ]; then _no none; continue; fi
        _f=$(_facts "$D") || { _no denied; continue; }
        _t= _g=-$_nl-$_nl-
        if [ -L "$D" ]; then
            _t=$(readlink -n -- "$D"; printf x); _t=${_t%x}
            [ ! -e "$D" ] || _g=$(_facts "$D" -L) || _g=-$_nl-$_nl-
        fi
        _ok "$_f$_nl$_g$_nl$_t"
    done
}

# Where $D leads, with all links on the way there resolved, into R.
_real() {
    R=$(readlink -f -- "$D" && printf x) && R=${R%"${_nl}x"} && [ -n "$R" ] && return
    [ ! -L "$D" ] || return 1
    R=$D
}

# What tells whether $1 is still the same, into K. P is the same without what changes when the file gets
# another name. They only have the hash if that is enough.
_key() {
    _x= _s= K= P=
    if [ -n "$_h" ]; then _x=$($_h < "$1") && [ -n "$_x" ] || return 1; fi
    case $_hash in sha256 | md5) K=$_hash:${_x%% *} P=$K; return ;; esac
    [ $_stat = stat ] || return 1
    _s=$(stat -c '%s %y %i %d' -- "$1") || return 1
    _c=$(stat -c '%z' -- "$1") || return 1
    set -- $_x $_s; IFS=_; P="stat:$*"; IFS=" "
    set -- $_c; IFS=_; K="$P:$*"; IFS=" 	$_nl"
}

# Describe $1, an absolute path without links in it: what it is, the two keys, facts, and the path.
_id() {
    _k=none K=- P=- _m='- - - - - -' _w=0
    if [ -L "$1" ]; then _k=link
    elif [ -d "$1" ]; then _k=dir
    elif [ -f "$1" ]; then
        _k=file
        if [ ! -r "$1" ]; then _k=denied; else _key "$1" || { K=- P=-; }; fi
        [ ! -w "$1" ] || _w=1
        if [ $_stat = stat ]; then _m=$(stat -c '%a %u %g %h %s %Y' -- "$1"); fi
        [ -n "$_m" ] || _m='- - - - - -'
    elif [ -e "$1" ]; then _k=other; fi
    I=$_k$_nl$K$_nl$P$_nl$_m\ $_w$_nl$1
}
_do_ident() { _d "$1"; if _real; then _id "$R"; _ok "$I"; else _no unresolved; fi; }

_do_read() {
    _d "$2"
    _real || { _no unresolved; return; }
    if [ ! -e "$R" ]; then _no none; return; fi
    if [ ! -f "$R" ]; then _no type; return; fi
    if [ ! -r "$R" ]; then _no denied; return; fi
    _n=$(($(wc -c < "$R")))
    if [ "$_n" -gt "$1" ]; then _no large "$_n"; return; fi
    _id "$R"; _ok "$I"
    #@reading
    printf 'ok %s\n' "$_n"
    # Exactly that many bytes, even if the file is shorter by now.
    [ "$_n" = 0 ] || { cat < "$R"; _take "$_n" < /dev/zero; } | _take "$_n"
    #@read
    _id "$R"; _ok "$I"
}

_do_list() {
    _d "$1"
    [ -d "$D" ] && [ -r "$D" ] || { _no denied; return; }
    _ok "$(($($_ls -- "$D" | head -n 1001 | wc -l)))"
}

# The number of entries of $D, and a line for each: mode, size, time and name, then `/`, as only that cannot
# be in a name. Links count as what they lead to. If there are more than $1, the last ones are described.
_entries() (
    _m=$1; cd "$D" || exit; set +f; set -- .[!.]* ..?* *
    echo $#
    [ $# -le "$_m" ] || shift $(($# - _m))
    if [ $_stat = stat ]; then stat -L -c '%f %s %Y %n/' -- "$@"; exit; fi
    for _a; do
        if [ -d "$_a" ]; then _k=4000; elif [ -e "$_a" ]; then _k=8000; else continue; fi
        printf '%s - - %s/\n' $_k "$_a"
    done
)
_do_dir() {
    _d "$2"
    [ -d "$D" ] && [ -r "$D" ] && [ -x "$D" ] || { _no denied; return; }
    _ok "$(_entries "$1")"
}

# The directory of $1 into B.
_parent() { B=${1%/*}; B=${B:-/}; }

# The file with new contents. Only this connection knows it, and deletes it in the end.
T= O=
_clean() { [ -z "$T" ] || rm -f -- "$T"; [ -z "$O" ] || rm -f -- "$O"; T= O=; }
_token() { case $1 in '' | *[!0-9a-zA-Z]*) return 1 ;; esac; }

_do_stage() {
    _clean
    _token "$1" || { _no token; return; }
    _d "$4"; _l=$D; _d "$5"; _parent "$D"
    case $2 in tmp) B=${TMPDIR:-/tmp} ;; esac
    [ -d "$B" ] && [ -w "$B" ] && [ -x "$B" ] || { _no directory; return; }
    T=${B%/}/.claritty-$1.new
    # Fails if there is anything with that name, even a link.
    (set -C; : > "$T") || { T=; _no create; return; }
    # Take over the owner, permissions, and what else belongs to the file, as far as that is allowed.
    # For a moment this has the old contents, which who can read them could read before.
    if [ "$2" = same ] && [ -f "$_l" ]; then
        cp --preserve=mode,ownership,xattr -- "$_l" "$T" || cp -p -- "$_l" "$T"
        # `commit` gives it the permissions again, or finds that the file is protected.
        chmod u+rw "$T"
    fi
    _sink=cat; dd conv=fsync < /dev/null > "$T" && _sink='dd bs=65536 conv=fsync'
    _ok ''
    #@staging
    # Whatever goes wrong with the file, take all that is sent.
    if _take "$3" | { $_sink > "$T" || { cat > /dev/null; false; }; } \
        && [ "$(($(wc -c < "$T")))" = "$3" ]; then
        _id "$T"
        if [ "$P" = - ]; then _clean; _no identity; return; fi
        _n=$P _z=$3; _ok "$I"
    else
        _clean; _no space
    fi
}

_conflict() { _clean; _no conflict "$1"; }

# Whether there is a file at $R that has the key $1.
_same() {
    if [ -L "$R" ]; then _why=link
    elif [ -d "$R" ]; then _why=directory
    elif [ ! -e "$R" ]; then _why=deleted
    elif [ ! -f "$R" ]; then _why=type
    elif ! _key "$R"; then _why=denied
    elif [ "$K" != "$1" ]; then _why=changed
    else return 0; fi
    return 1
}

# Swap two names in one step.
_exchange() { mv --exchange --no-copy -T -- "$1" "$2"; }

_do_commit() {
    # Finish this even if the connection is gone.
    trap '' HUP INT TERM
    _commit "$@"
    trap - HUP INT TERM
}
_commit() {
    [ -n "$T" ] && [ -f "$T" ] || { T=; _no gone; return; }
    _d "$2"; _e=$D; _d "$3"; _p=$D; _d "$4"; R=$D; _parent "$R"
    #@commit
    if [ "$_e" = none ]; then
        if [ -e "$R" ] || [ -L "$R" ]; then _conflict exists; return; fi
        case $5 in '' | *[!0-7]*) ;; *) chmod "$5" "$T" ;; esac
        #@window
        # Both ways fail if there is something by now.
        ln -- "$T" "$R" || (set -C; cat < "$T" > "$R") || { _conflict exists; return; }
        _finish; return
    fi

    _same "$_e" || { _conflict $_why; return; }
    [ -w "$R" ] || { _clean; _no readonly; return; }
    if [ "$1" = rename ]; then
        # With other names for the file, it would only be replaced under this one.
        if [ $_stat = stat ]; then
            set -- $(stat -c '%a %h %u:%g' -- "$R") $(stat -c '%u:%g' -- "$T")
        else
            set -- $(ls -ldn -- "$R"); _u=$3:$4 _v=$2
            set -- $(ls -ldn -- "$T"); set -- - "$_v" "$_u" "$3:$4"
        fi
        if [ "$2" != 1 ]; then _clean; _no links; return; fi
        if [ "$3" != "$4" ]; then _clean; _no owner; return; fi
        [ "$1" = - ] || chmod "$1" "$T" || { _clean; _no owner; return; }
        #@checked
        if [ $_swap = 1 ] && _exchange "$T" "$R"; then _swapped; else _replace; fi
    else
        _overwrite
    fi
}

# The new file is there and what was replaced is $T. Nobody else can have changed that unseen: it is
# what was there in the moment of the swap.
_swapped() {
    #@swapped
    if [ -f "$T" ] && [ ! -L "$T" ] && _key "$T" && [ "$P" = "$_p" ]; then
        _finish; return
    fi
    # That was something else than it should have been, so it goes back.
    if _exchange "$T" "$R"; then
        # Unless somebody put a new one there since. Then it is that which replaces it.
        { _key "$T" && [ "$P" = "$_n" ]; } || _exchange "$T" "$R"
        _conflict changed
    else
        D=$T T=; _no lost "$D"
    fi
}

# Without a way to swap: keep hold of the file under another name, look at it again, and rename. The time
# from the last test to the end of `mv` is what is left for others to put a new file there unseen.
_replace() {
    O=${T%.new}.old
    if ln -- "$R" "$O"; then
        _key "$O" && [ "$P" = "$_p" ] || { _conflict changed; return; }
        #@linked
        [ ! -L "$R" ] && [ "$R" -ef "$O" ] || { _conflict changed; return; }
    else
        O=
        #@linked
        _same "$_e" || { _conflict $_why; return; }
    fi
    #@window
    mv -f -- "$T" "$R" || { _clean; _no rename; return; }
    #@renamed
    if [ -d "$R" ]; then T=$R/${T##*/}; _conflict directory; return; fi
    # Somebody wrote into the old file in the meantime. It is still there, so nothing is lost.
    if [ -n "$O" ] && ! { _key "$O" && [ "$P" = "$_p" ]; }; then
        T=
        # Unless there is a new one by now, which replaces both.
        if _key "$R" && [ "$P" = "$_n" ] && ! mv -f -- "$O" "$R"; then
            D=$O O=; _no lost "$D"; return
        fi
        _conflict changed; return
    fi
    _finish
}

# Write into the file itself. Others see it incomplete, and it is what a full disk leaves behind.
_overwrite() {
    O=${TMPDIR:-/tmp}; O=${O%/}/.claritty-${T##*.claritty-}; O=${O%.new}.old
    (set -C; cat < "$R" > "$O") || { _clean; _no space; return; }
    #@linked
    _same "$_e" || { _conflict $_why; return; }
    #@window
    if cat < "$T" > "$R" && cmp -s -- "$T" "$R"; then _finish; return; fi
    # Back to what it was. That needs no more room than there was before.
    if cat < "$O" > "$R" && cmp -s -- "$O" "$R"; then _clean; _no space; return; fi
    # The only copy that is left.
    D=$O O=; _clean; _no damaged "$D"
}

# Look at the result.
_finish() {
    _clean
    #@finished
    _id "$R"; _ok "$I"
}

_do_drop() {
    if _token "$1"; then
        _d "$2"; _parent "$D"
        for _b in "$B" "${TMPDIR:-/tmp}"; do
            rm -f -- "${_b%/}/.claritty-$1.new" "${_b%/}/.claritty-$1.old"
        done
    fi
    _ok ''
}

# Run something for 8 seconds at most. Without `timeout` this does not end what that started itself. If such
# a program hangs as well the other side gives up on the connection.
_limit() {
    if timeout 1 true; then timeout 8 "$@"; return; fi
    "$@" & _a=$!
    { sleep 8; kill -9 $_a; } > /dev/null 2>&1 & _b=$!
    wait $_a; _a=$?
    kill $_b; return $_a
}

# Only ever reads, and never secrets. The files of CONFIG can name programs to run, so they have to be
# where only the user puts some.
_do_kubectl() {
    _m=$1 _p=$2; _d "$3"; _c=$D; shift 3
    case $_p in kubectl | oc) ;; *) _no program; return ;; esac
    command -v $_p > /dev/null || { _no program; return; }
    if [ "$_c" != - ]; then
        IFS=:
        for _a in $_c; do
            case $_a in */../*) _c= ;; "${HOME:-/-}"/.kube/*) ;; *) _c= ;; esac
        done
        IFS=" 	$_nl"
        [ -n "$_c" ] || { _no config; return; }
    fi
    _n=$#
    while [ $_n != 0 ]; do _d "$1"; shift; set -- "$@" "$D"; _n=$((_n - 1)); done
    case "$1 $2" in 'get secret'* | 'get -'*) _no verb; return ;; 'get '*) ;; *) _no verb; return ;; esac
    _o=$(
        unset KUBECONFIG
        [ "$_c" = - ] || { KUBECONFIG=$_c; export KUBECONFIG; }
        { _limit $_p "$@" < /dev/null 2>&1; printf '\nexit %s' $?; } | _take $((_m + 9))
    )
    case $_o in
        *"${_nl}exit 0") _ok "${_o%"$_nl"*}" ;;
        *"${_nl}exit 124" | *"${_nl}exit 137") _no timeout ;;
        *"${_nl}exit "*) _o=${_o%"$_nl"*}; _o=${_o%"$_nl"}; _no failed "$(printf %.300s "${_o##*"$_nl"}")" ;;
        *) _no large ;;
    esac
}

_host=$(uname -n)
printf '\nclaritty-agent 1 %s %s %s %s %s\n' "$1" "${_hash:-none}" $_stat $_swap "${_host:--}"
while IFS= read -r _line; do
    set -- $_line
    _v=$1; [ $# = 0 ] || shift
    case $_v in
        stat | list | dir | ident | read | stage | commit | drop | kubectl) _do_$_v "$@" ;;
        ping) _ok '' ;;
        *) _no verb ;;
    esac
done
_clean
