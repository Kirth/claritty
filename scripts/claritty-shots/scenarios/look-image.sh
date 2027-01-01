# The default look in front of an image: list of paths, status bar, pinned header and palette.
#@size 90x30
#@colors default
#@option completion.paths=true
#@option status_bar.enabled=true
#@option prompt.managed=true
#@option blocks.context_rows=true
#@option production.hosts=["prod-*"]
. "$HERE/look-lib.sh"
. "$HERE/background-image-lib.sh"
look_setup
magick -size 900x600 xc: \
  -sparse-color bilinear '0,0 #1a0530 899,0 #c03060 0,599 #300a60 899,599 #ff9060' \
  -depth 8 "$HOME_DIR/image.png" || fail 'cannot write the image'

# bar_pixel: color of the status bar where it has no text, as `R G B`.
bar_pixel() {
  magick "$(last_shot)" -depth 8 -crop "1x1+$((WIN_W * 57 / 100))+$((WIN_H - 6))" +repage rgb:- \
    | od -An -tu1 | xargs
}

run_in_term 'cd ~/Work'
run_in_term 'clear'
shot no-image                          # 01
[ "$(bar_pixel)" = '12 2 17' ] || fail "the bar is $(bar_pixel) without an image"
option 'window.background_image.path="~/image.png"'
type_text 'ls ./'
pause
key Down
pause
shot list                              # 02
[ "$(bar_pixel)" != '12 2 17' ] || fail 'the bar hides the image'
key Escape
key ctrl+u

# The header hides a row of the terminal, so it is opaque.
run_in_term 'seq 60'
shot header                            # 03

look_history
key ctrl+shift+r
type_text 'git'
sleep_ms 400
shot palette                           # 04
key Escape

# Production looks the same as without an image.
run_in_term 'clear'
run_in_term 'ssh() { sleep 4; }'
start_in_term 'ssh deploy@prod-1'
sleep_ms 1500
shot production                        # 05
[ "$(bar_pixel)" = '65 25 41' ] || fail "the bar in production is $(bar_pixel)"
wait_for_prompt
