#!/usr/bin/env bash
# The daemon is killed while a crowd waits on it. Everybody must carry on at once: the kernel can
# get stuck closing our files, and then they hang for good. kill.sh <swarmd> <scratch dir> [times] [agents]
B=$(realpath "$1"); mkdir -p "${2:?scratch folder}"; S=$(realpath "$2")/kill; T=${3:-20}; A=${4:-32}; bad=0
for i in $(seq "$T"); do
  D=$S/p$i; sudo rm -rf "$D"; mkdir -p "$D"; "$B" seed "$D" 8 >/dev/null
  sudo "$B" watch "$D" >"$D.log" 2>&1 & w=$!
  for _ in $(seq 100); do grep -q "swarmd: watching" "$D.log" && break; sleep 0.1; done
  "$B" hammer "$D" "$A" 400 4 inplace >/dev/null 2>&1 & h=$!
  sleep "0.$((RANDOM % 8 + 2))"; d=$(pgrep -f "^[^ ]*swarmd watch $D\$" | head -1); [ -n "$d" ] || { echo "try $i: no daemon to kill (is the binary called swarmd?)"; cat "$D.log"; kill -KILL $h; exit 2; }; sudo kill -KILL "$d"
  gone=no; for _ in $(seq 50); do [ -e "/proc/$d/task" ] && [ -n "$(ls /proc/"$d"/task 2>/dev/null)" ] || { gone=yes; break; }; sleep 0.1; done
  [ $gone = yes ] || { bad=$((bad + 1)); echo "try $i: still not gone after 5 s"; sudo cat "/proc/$d/task/"*/stack 2>/dev/null | grep -E "fsnotify|inotify|srcu" | sort | uniq -c | head -5; }
  # A waiting program can be killed, which also frees the daemon.
  kill -KILL $h 2>/dev/null; wait $h $w 2>/dev/null
done
echo "$bad of $T kills got stuck"; sudo rm -rf "$S"; [ $bad = 0 ]
