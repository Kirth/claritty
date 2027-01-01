# An image behind the text: every way to fit it into a wide and a tall window, and what is above it.
. "$HERE/links.sh"
. "$HERE/background-image-lib.sh"
links_setup
background='24 24 24'

# The colors of the corners at full strength, in a window with the shape of the image or not.
test_image "$HOME_DIR/wide.png" 640 320
run_in_term 'ls -l --color=always'
option 'window.background_image.path="~/wide.png"' 'window.background_image.opacity=1.0' \
  'window.background_image.fit="Stretch"'
shot stretch                           # 01
corners_are '255 0 0' '0 255 0' '0 0 255' '255 255 0'
# Blended with #181818.
option 'window.background_image.opacity=0.5'
shot stretch-half                      # 02
corners_are '140 12 12' '12 140 12' '12 12 140' '140 140 12'
option 'window.background_image.opacity=0.0'
shot invisible                         # 03
corners_are "$background" "$background" "$background" "$background"

option 'window.background_image.opacity=0.6'
for size in '100 30 wide' '50 50 tall'; do
  read -r columns lines name <<< "$size"
  resize "$columns" "$lines"
  for fit in Cover Contain Stretch Tile Center; do
    option "window.background_image.fit=\"$fit\""
    shot "$name-${fit,,}"              # 04 - 08, 14 - 18
  done
  for anchor in TopLeft BottomRight; do
    for fit in Cover Contain; do
      option "window.background_image.fit=\"$fit\"" "window.background_image.anchor=\"$anchor\""
      shot "$name-${fit,,}-${anchor,,}"
    done
  done
  option 'window.background_image.fit="Center"' 'window.background_image.anchor="Right"'
  shot "$name-center-right"
  option 'window.background_image.anchor="Center"'
done

# The image is twice as wide as high, so these are at known places.
resize 100 30
option 'window.background_image.opacity=1.0' 'window.background_image.anchor="TopLeft"'
shot position-center
pixel_is 0 0 255 0 0
pixel_is 639 0 0 255 0
pixel_is 0 319 0 0 255
pixel_is 639 319 255 255 0
pixel_is 640 320 $background
option 'window.background_image.anchor="BottomRight"' 'window.background_image.fit="Contain"'
shot position-contain
pixel_is -1 -1 255 255 0
pixel_is 0 -1 0 0 255
pixel_is -1 $((WIN_H - WIN_W / 2 + 1)) 0 255 0
pixel_is 0 0 $background
option 'window.background_image.fit="Tile"'
shot position-tile
pixel_is 0 0 255 0 0
pixel_is 639 319 255 255 0
pixel_is 640 320 255 0 0

# What is above the image: backgrounds of cells, selected text, and popups.
option 'window.background_image.fit="Cover"' 'window.background_image.anchor="Center"' \
  'window.background_image.opacity=0.35'
run_in_term 'clear'
run_in_term 'ls -l --color=always'
run_in_term "printf '\\e[7m reverse \\e[0m \\e[41m red \\e[0m \\e[48;2;24;24;24m same as the background \\e[0m default\\n'"
drag_cells 5 2 30 4
shot cells
key ctrl+shift+r
sleep_ms 500
shot palette
key Escape

# The window as a whole is translucent, over black.
option 'window.opacity=0.5' 'window.background_image.fit="Stretch"' 'window.background_image.opacity=0.5'
shot translucent
corners_are '70 6 6' '6 70 6' '6 6 70' '70 70 6'
if [ "$BACKEND" = wayland ]; then
  # Over white this also shows that nothing else makes the window translucent.
  (cd "$STATE" && env -i HOME="$STATE/behind" XDG_RUNTIME_DIR="$XDG_RUNTIME_DIR" PATH="$PATH" \
    WAYLAND_DISPLAY="$WAYLAND_DISPLAY" LD_LIBRARY_PATH="$LD_LIBRARY_PATH" \
    LIBGL_DRIVERS_PATH="$LIBGL_DRIVERS_PATH" __EGL_VENDOR_LIBRARY_DIRS="${__EGL_VENDOR_LIBRARY_DIRS:-}" \
    GBM_BACKENDS_PATH="$GBM_BACKENDS_PATH" LIBGL_ALWAYS_SOFTWARE=1 FONTCONFIG_FILE="$STATE/fonts.conf" \
    "$bin" --class behind --config-file /dev/null -o 'colors.primary.background="#ffffff"' \
    -o 'colors.primary.foreground="#ffffff"' -o 'status_bar.enabled=false' \
    -o 'general.ipc_socket=false' -e sleep 600) >"$STATE/behind.log" 2>&1 &
  sleep_ms 2000
  shot translucent-over-white
  corners_are '197 133 133' '133 197 133' '133 133 197' '197 197 133'
  option 'window.opacity=1.0'
  shot opaque-over-white
  corners_are '140 12 12' '12 140 12' '12 12 140' '140 140 12'
  swaymsg -q '[app_id=behind] kill'
fi
option 'window.opacity=1.0' 'window.background_image.path="None"'
shot off
corners_are "$background" "$background" "$background" "$background"

# The image also is behind the status bar and the padding.
option 'window.background_image.path="~/wide.png"' 'status_bar.enabled=true'
shot status-bar
