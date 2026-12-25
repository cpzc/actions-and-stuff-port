#!/bin/sh
# Start the modded build of a test instance with the control socket, wait for the world,
# screenshot it and print the mod's debug log.
#   sh tools/test_game.sh <screenshot.png> [world, default ans-test] [item]
# One-time setup (your own instances and worlds stay untouched):
#   horizon-launcher instance create ans-test
#   horizon-launcher native-build dist/actions_and_stuff --instance ans-test
# ANS_INSTANCE picks another instance. The game starts through the launcher's `play`, because
# Horizon refuses prepared files the launcher hasn't registered for the run (seen since the
# 2026-12-24 nightly). The first start of a new build can take minutes while the launcher copies it.
[ -n "$1" ] || { echo "usage: sh tools/test_game.sh <shot.png> [world] [item]" >&2; exit 2; }
SHOT="$1"; WORLD="${2:-ans-test}"; INSTANCE="${ANS_INSTANCE:-ans-test}"
LAUNCHER="$LOCALAPPDATA/Programs/Horizon Launcher/horizon-launcher.exe"
INFO=$("$LAUNCHER" instance list 2>/dev/null | grep -A1 -F "$INSTANCE (")
BUILD=$(echo "$INFO" | grep -o 'native-[0-9a-f]*-[0-9a-f]*' | head -1)
DIR=$(echo "$INFO" | sed -n '2s/^ *//p' | tr -d '\r')
[ -n "$BUILD" ] || { echo "instance '$INSTANCE' has no native build: see the setup in this script" >&2; exit 1; }
CTL="$APPDATA/horizon-launcher/versions/$BUILD/horizon-ctl.exe"
T="$(cygpath -m "$TEMP")/ans-testgame"; SOCK="$T/control.json"; LOG="$TEMP/actions_and_stuff-debug.log"
ctl() { t="$1"; shift; "$CTL" --socket "$SOCK" --timeout "$t" "$@"; }
mkdir -p "$TEMP/ans-testgame"
ctl 3 quit >/dev/null 2>&1 && sleep 4
rm -f "$LOG" "$TEMP/ans-testgame/control.json"
grep -qs '^mod.actions_and_stuff:' "$DIR/horizon-mods.txt" || echo 'mod.actions_and_stuff:true' >> "$DIR/horizon-mods.txt"
"$LAUNCHER" play --instance "$INSTANCE" --version "$BUILD" --world "$WORLD" --creative --arg=--control --arg=--control-socket \
  --arg="$SOCK" --arg=--render-distance --arg=8 > "$TEMP/ans-testgame/client.log" 2>&1 &
PLAY=$!
while [ ! -f "$TEMP/ans-testgame/control.json" ]; do
  kill -0 $PLAY 2>/dev/null || { echo "the game did not start:" >&2; tail -5 "$TEMP/ans-testgame/client.log" >&2; exit 1; }
  sleep 2
done
ctl 240 wait-ready >/dev/null 2>&1
sleep 6
ctl 10 command "time set noon" >/dev/null 2>&1
ctl 10 look 0 -10 >/dev/null 2>&1
sleep 2
ctl 30 screenshot "$SHOT" >/dev/null
echo "build: $BUILD"
[ -s "$LOG" ] || { echo "the mod did not load: it wrote no $LOG" >&2; exit 1; }
cut -c1-1200 "$LOG"
# Optional third argument: an item to hold for a second screenshot (<shot>-item.png).
if [ -n "$3" ]; then
  ctl 10 command "clear @s" >/dev/null 2>&1
  ctl 10 command "give @s $3" >/dev/null 2>&1
  ctl 10 select 1 >/dev/null 2>&1
  sleep 2
  ctl 30 screenshot "${SHOT%.png}-item.png" >/dev/null
  sleep 1
  grep -a "held 'minecraft" "$LOG" | head -1 | cut -c1-600
fi
