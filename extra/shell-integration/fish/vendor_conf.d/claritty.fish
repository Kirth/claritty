# Claritty starts fish with its shell integration directory first in XDG_DATA_DIRS, which is how
# fish found this file. Put XDG_DATA_DIRS back and load the integration.

if set -q CLARITTY_SI_FISH_XDG_DIR
    if set -q CLARITTY_SI_FISH_XDG_UNSET
        set -e XDG_DATA_DIRS
    else
        set -l __claritty_dirs
        for __claritty_dir in (string split : -- $XDG_DATA_DIRS)
            test "$__claritty_dir" = "$CLARITTY_SI_FISH_XDG_DIR"; or set -a __claritty_dirs $__claritty_dir
        end
        if set -q __claritty_dirs[1]
            set -gx XDG_DATA_DIRS (string join : -- $__claritty_dirs)
        else
            set -e XDG_DATA_DIRS
        end
        set -e __claritty_dir
    end
    set -e CLARITTY_SI_FISH_XDG_DIR
    set -e CLARITTY_SI_FISH_XDG_UNSET

    source (status dirname)/../../claritty.fish
end
