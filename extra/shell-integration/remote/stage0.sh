# Loads the shell integration of Claritty on another host, first part. See docs/remote-integration.md.
#
# The ssh function of the integration runs `exec sh -c 'THIS' sh 'BLOB' 'VARS'` over there. This unpacks
# the blob, which is bootstrap.sh with the scripts, and runs it. If that is not possible, or returns, it
# starts the login shell the way it would have been without all this.
#
# Lines with a comment are dropped, the others joined with spaces. The login shell of the user over there
# parses the quotes around it and may be fish or tcsh, so there can be no single quote, `!` or backslash
# in it. And a host which prints the command in an error message must not send a valid mark that way, so
# the escape character comes from awk.
#
# INT is ignored only while the session is set up, so an impatient Ctrl+C cannot kill it.
trap "" INT QUIT TSTP; unset SHLVL;
o="# claritty";
s=$(printf %s "$1" | base64 -d 2>/dev/null | gzip -dc 2>/dev/null);
case $s in "$o"*) ;; *) s=$(printf %s "$1" | openssl base64 -d -A 2>/dev/null | gzip -dc 2>/dev/null);; esac;
case $s in "$o"*) eval "$s";; *)
i=${2#*SCOPE=}; i=${i%%&*};
awk -v f="%c]133;P;k=scope;ready=id=%s&si=0%c" -v i="$i" "BEGIN{printf(f,27,i,7)}" 2>/dev/null;; esac;
trap - INT QUIT TSTP;
: "${SHELL:=/bin/sh}";
(exec -a x true) 2>/dev/null && exec -a "-${SHELL##*/}" "$SHELL";
exec "$SHELL" -l
