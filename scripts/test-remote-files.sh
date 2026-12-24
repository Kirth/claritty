#!/bin/sh
# Test the connection behind links to files on other machines, beyond what `cargo test` does by itself:
# over real ssh, to servers of several ages in Docker containers, through up to three hosts.
#
#   scripts/test-remote-files.sh [TEST_BINARY]
#
# Without the test binary of `alacritty` it is built. Needs docker, ssh and Python 3.9.
set -eu
cd "$(dirname "$0")/.."
if [ $# = 0 ]; then
  set -- "$(cargo test -p alacritty --no-run --message-format=json \
    | grep -o '"executable":"[^"]*/deps/alacritty-[^"]*' | cut -d '"' -f 4 | tail -n 1)"
fi
exec python3 scripts/test-remote-integration.py --files "$1"
