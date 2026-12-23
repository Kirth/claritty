# Claritty starts zsh with ZDOTDIR pointing at this directory, so this file runs instead of the
# user's ~/.zshenv. It puts ZDOTDIR back, runs the user's .zshenv exactly where zsh would have,
# and loads the shell integration. zsh then goes on with .zprofile, .zshrc and .zlogin from the
# user's ZDOTDIR as usual.

if [[ -n ${CLARITTY_SI_ZDOTDIR+set} ]]; then
    builtin export ZDOTDIR=$CLARITTY_SI_ZDOTDIR
    builtin unset CLARITTY_SI_ZDOTDIR
else
    builtin unset ZDOTDIR
fi

{
    builtin typeset _claritty_zshenv=${ZDOTDIR:-$HOME}/.zshenv
    [[ ! -r $_claritty_zshenv ]] || builtin source -- $_claritty_zshenv
} always {
    # Loaded now, before .zshrc, so the hooks exist even when .zshrc fails. The integration
    # keeps its hooks last on every prompt, so hooks added by .zshrc still run before them.
    if [[ -o interactive ]]; then
        builtin typeset _claritty_zshenv=${${(%):-%x}:A:h:h}/claritty.zsh
        [[ ! -r $_claritty_zshenv ]] || builtin source -- $_claritty_zshenv
    fi
    builtin unset _claritty_zshenv
}
