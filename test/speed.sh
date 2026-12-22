#!/usr/bin/env bash
# How fast can it go? Usage: speed.sh <scratch dir>
B=$(cd "$(dirname "$0")/.." && pwd)/target/release/swarmd; mkdir -p "${1:?scratch folder}"; D=$(realpath "$1")/speed
one() { # agents calls files pause
  for on in 0 1; do sudo rm -rf "$D" "$D.missing"; mkdir -p "$D"; "$B" seed "$D" $3
  [ $on = 1 ] && { sudo "$B" watch "$D" >"$D.log" 2>&1 & sleep 0.5; }
  echo -n "daemon=$on "; PAUSE_MS=$4 timeout 100 "$B" hammer "$D" $1 $2 $3 rename
  [ $on = 1 ] && { p=$(pgrep -f "^[^ ]*swarmd watch $D\$" | head -1); awk '/VmRSS/{printf "   rss %d MB",$2/1024}' /proc/$p/status; awk '{printf "  cpu %.1fs\n",($14+$15)/100}' /proc/$p/stat; sudo pkill -f "^[^ ]*swarmd watch $D\$"; wait 2>/dev/null; grep panicked -A1 "$D.log"; }; done; }
one 32 40 4 0; one 32 40 64 0; one 128 20 4 200; one 128 20 64 50; one 256 20 64 200; one 256 20 256 0
sudo rm -rf "$D" "$D.log" "$D.missing"
