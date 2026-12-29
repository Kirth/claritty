# Helpers for the completion* scenarios, sourced by them.

. "$HERE/links.sh"

completion_setup() {
  mkdir -p "$demo/scripts" "$demo/my files/deep"
  printf 'x\n' > "$demo/setup.py"
  printf 'x\n' > "$demo/.hidden"
  links_setup
  mkdir -p "$STATE/bin"
}

# Longer than the pause before the list opens.
pause() { sleep_ms 600; }

# argument_is TEXT: what `show` got.
argument_is() { [ "$(cat "$HOME_DIR/argument")" = "$1" ] || fail "the argument was '$(cat "$HOME_DIR/argument")', not '$1'"; }
