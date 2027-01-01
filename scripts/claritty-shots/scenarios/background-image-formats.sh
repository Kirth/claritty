# Files for the image behind the text: formats, errors, changes while the terminal runs, and a start
# with an image. Errors are shown like those of the configuration, without the image.
. "$HERE/links.sh"
. "$HERE/background-image-lib.sh"
links_setup
errors() { grep -ac 'Unable to load background image' "$STATE/alacritty.log"; }
error_is() { grep -aq "Unable to load background image .*$1" "$STATE/alacritty.log" || fail "no error about '$1'"; }
# The message covers the lower corners.
upper_corners_are() { pixel_is 0 0 $1 "$3"; pixel_is -1 0 $2 "$3"; }
red='255 0 0' green='0 255 0' background='24 24 24'

test_image "$STATE/image.png" 640 320
image() { magick "$STATE/image.png" "$@" || fail "cannot convert the image"; }
image -depth 16 "PNG64:$HOME_DIR/rgba16.png"
image -interlace PNG "$HOME_DIR/interlaced.png"
image -colors 200 "PNG8:$HOME_DIR/palette.png"
image -colorspace Gray "$HOME_DIR/gray.png"
image -channel A -evaluate set 50% +channel "PNG32:$HOME_DIR/alpha.png"
image -quality 95 "$HOME_DIR/baseline.jpg"
image -quality 95 -interlace JPEG "$HOME_DIR/progressive.jpg"
image -quality 95 -colorspace Gray "$HOME_DIR/gray.jpg"
image -quality 95 -colorspace CMYK "$HOME_DIR/cmyk.jpg"
# Longer than a texture can be.
image -resize '9000x400!' "$HOME_DIR/long.png"

option 'window.background_image.opacity=1.0' 'window.background_image.fit="Stretch"'
# JPEG and palettes change colors a bit.
for file in rgba16.png interlaced.png palette.png baseline.jpg progressive.jpg cmyk.jpg long.png; do
  option "window.background_image.path=\"~/$file\""
  shot "${file/./-}"
  upper_corners_are "$red" "$green" 30
done
option 'window.background_image.path="~/alpha.png"'
shot alpha
upper_corners_are '140 12 12' '12 140 12' 6
for file in gray.png gray.jpg; do
  option "window.background_image.path=\"~/$file\""
  shot "${file/./-}"
  read -r r g b < <(magick "$(last_shot)" -depth 8 -crop '1x1+0+0' +repage rgb:- | od -An -tu1)
  [ "$r" = "$g" ] && [ "$g" = "$b" ] && [ "$r" -gt 40 ] || fail "$file is not gray: $r $g $b"
done
[ "$(errors)" = 0 ] || fail 'an image did not load'

# The same path with another image, and then with the old one.
cp "$STATE/image.png" "$HOME_DIR/changing.png"
option 'window.background_image.path="~/changing.png"'
shot before-change
upper_corners_are "$red" "$green" 4
image -flop "$HOME_DIR/changing.png"
option 'window.background_image.opacity=1.0'
shot changed
upper_corners_are "$green" "$red" 4

# Errors. Each takes the image away.
broken() {
  local count; count=$(errors)
  option "window.background_image.path=\"$1\""
  [ "$(errors)" -gt "$count" ] || fail "no error for $1"
  error_is "$2"
  shot "error-$3"
  upper_corners_are "$background" "$background" 0
  # Close the message, for the next one to show.
  key ctrl+l
  sleep_ms 300
  option 'window.background_image.path="~/changing.png"'
}
head -c 2000 "$STATE/image.png" > "$HOME_DIR/cut.png"
head -c 3000 "$HOME_DIR/baseline.jpg" > "$HOME_DIR/cut.jpg"
echo 'not an image' > "$HOME_DIR/text.png"
truncate -s 65M "$HOME_DIR/huge.png"
mkfifo "$HOME_DIR/pipe.png"
broken '~/missing.png' 'No such file' missing
broken '~/text.png' 'Neither a PNG nor a JPEG' text
broken '~/cut.png' '' cut-png
broken '~/huge.png' 'larger than 64 MiB' huge
broken '~/pipe.png' 'Not a regular file' pipe
broken '~' '' directory
option 'window.background_image.path="~/cut.jpg"'
shot cut-jpg
alacritty_alive || fail 'the terminal is gone'

# From the start, over a path in the configuration.
option 'window.background_image.path="None"'
close_terminal
opts+=(-o 'window.background_image.path="~/changing.png"' -o 'window.background_image.fit="Stretch"'
  -o 'window.background_image.opacity=1.0')
start_terminal
sleep_ms 600
shot start
corners_are '0 255 0' '255 0 0' '255 255 0' '0 0 255'

# A configuration file that changes, with a path relative to it. Its errors go away with the next
# change.
close_terminal
opts=("${opts[@]:0:${#opts[@]}-6}")
mkdir "$STATE/config"
cp "$STATE/image.png" "$STATE/config/relative.png"
config() {
  sed 's/^live_config_reload = false/live_config_reload = true/' "$harness/alacritty.toml" > "$STATE/config/new"
  printf '\n[window.background_image]\nopacity = 1.0\nfit = "Stretch"\n%s\n' "$1" >> "$STATE/config/new"
  mv "$STATE/config/new" "$STATE/config/alacritty.toml"
}
harness=$HERE
config ''
HERE=$STATE/config start_terminal
shot file-without-image
corners_are "$background" "$background" "$background" "$background"
config 'path = "relative.png"'
sleep_ms 1500
shot file-relative
corners_are '255 0 0' '0 255 0' '0 0 255' '255 255 0'
config 'path = "missing.png"'
sleep_ms 1500
shot file-missing
upper_corners_are "$background" "$background" 0
config 'path = "relative.png"'
sleep_ms 1500
shot file-again
corners_are '255 0 0' '0 255 0' '0 0 255' '255 255 0'
# The same configuration, with another image.
image -flop "$STATE/config/relative.png"
config 'path = "relative.png"'
sleep_ms 1500
shot file-changed
corners_are '0 255 0' '255 0 0' '255 255 0' '0 0 255'
