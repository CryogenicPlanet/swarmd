#!/bin/bash
# The disk stands still for some seconds, again and again, while many agents save:
#   test/disk.sh <image file> [agents 2000] [files 500] [minutes 1] [pause 5] [stall 3] [ext4|btrfs]
# Makes a small file system in the image. STALL=io (default) holds back what goes to the disk,
# like a slow or throttled disk; STALL=freeze uses fsfreeze, like a snapshot. Always undone at the end.
# No edit may get lost, doubled or end up in a conflict: these agents never change the same line.
set -u
I=${1:?image file}; A=${2:-2000}; F=${3:-500}; M=${4:-1}; P=${5:-5}; S=${6:-3}; FS=${7:-ext4}
B=${B:-$PWD/target/release/swarmd}; D=$I.mnt; w=; z=; N=swarmd-$(basename "$I" .img)-$$; L=
if [ "${STALL:-io}" = freeze ]; then hold() { sudo fsfreeze -f "$D"; }; thaw() { sudo fsfreeze -u "$D" 2>/dev/null; }
else hold() { sudo dmsetup suspend --noflush --nolockfs "$N"; }; thaw() { sudo dmsetup resume "$N" 2>/dev/null; }; fi
clean() { [ -n "$z" ] && kill "$z" 2>/dev/null; thaw; [ -n "$w" ] && sudo pkill -f "^[^ ]*swarmd watch $D/p\$"; sleep 0.5
  [ -n "${KEEP:-}" ] && { rm -rf "$KEEP"; mkdir -p "$KEEP"; sudo cp -r "$D/p/.git/swarmd" "$D/p/src" "$KEEP/"; sudo chown -R "$USER" "$KEEP"; }
  sudo umount "$D" && rm -rf "$D"; sudo dmsetup remove "$N" && sudo losetup -d "$L" && rm -f "$I"; }
trap clean EXIT; trap 'exit 1' INT TERM
truncate -s 6G "$I" && "mkfs.$FS" -q "$I" && mkdir -p "$D" && L=$(sudo losetup -f --show "$I") &&
  sudo dmsetup create "$N" --table "0 $(sudo blockdev --getsz "$L") linear $L 0" && sudo mount -o commit=1 "/dev/mapper/$N" "$D" && sudo chown "$USER" "$D" || exit 1
mkdir "$D/p"; "$B" seed "$D/p" "$F" >/dev/null
sudo env ${SWARM_TRACE:+SWARM_TRACE=1} ${SWARM_DEBUG:+SWARM_DEBUG=1} ${HOLD_MS:+HOLD_MS=$HOLD_MS} "$B" watch "$D/p" >"$I.log" 2>&1 & w=$!
for _ in $(seq 100); do grep -q "swarmd: watching" "$I.log" && break; sleep 0.1; done
d=$(pgrep -f "^[^ ]*swarmd watch $D/p\$" | head -1)
[ -n "$d" ] || { echo "NOT RUN, no daemon"; cat "$I.log"; exit 1; }
# The last one ends well before the last save, so everything can be merged by the final check.
if [ "$S" != 0 ]; then ( for _ in $(seq $((M * 60 / (9 + S) - 1))); do sleep 9; hold; sleep "$S"; thaw; done ) & z=$!; fi
DAEMON_PID=$d "$B" endure "$D/p" "$A" "$F" "$M" "$P" | awk '/^(LOST|DOUBLED)/ && ++n > 12 {next} 1'
grep -c CONFLICT "$D/p/.git/swarmd/log" | sed 's/^/conflicts in the log: /'
[ -n "${SWARM_DEBUG:-}" ] && echo "let in although somebody was writing: $(grep -c '^late' "$I.log")"
true
