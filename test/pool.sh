#!/usr/bin/env bash
# Pool-mode stress suite: claude, rename POOL=1, mixed POOL=1, with and without
# foreign /proc/<pid>/fd* lookers. Keeps any bad run (folder, log, .missing).
# Usage: pool.sh <swarmd-bin> <scratch-dir> <keep-dir> [rounds=10]
set -u

B=${1:?swarmd binary}
S=${2:?scratch dir}
BAD=${3:?keep dir}
ROUNDS=${4:-10}
SHARDS=${SWARM_SHARDS:-16}
LOCK=${LOCK:-}
BUSY=${BUSY:-14}
CHAOS_DROP=${CHAOS_DROP:-}
CHAOS_SEED=${CHAOS_SEED:-}
SUITES=${SUITES:-}

mkdir -p "$S" "$BAD"
S=$(realpath "$S")
BAD=$(realpath "$BAD")
B=$(realpath "$B")
LOG=${LOG:-$BAD/pool.log}
mkdir -p "$(dirname "$LOG")"

LOOKER="$S/pool-looker"
cat >"$LOOKER.c" <<'CEOF'
#define _GNU_SOURCE
#include <dirent.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

int main(int argc, char **argv) {
    if (argc < 2) return 1;
    const char *pid = argv[1];
    char dpath[128], fpath[256], lbuf[512], rbuf[512];
    snprintf(dpath, sizeof(dpath), "/proc/%s/fdinfo", pid);
    for (;;) {
        DIR *d = opendir(dpath);
        if (!d) { usleep(1000); continue; }
        struct dirent *de;
        while ((de = readdir(d)) != NULL) {
            if (de->d_name[0] < '0' || de->d_name[0] > '9') continue;
            snprintf(fpath, sizeof(fpath), "/proc/%s/fdinfo/%s", pid, de->d_name);
            int fd = open(fpath, O_RDONLY);
            if (fd >= 0) {
                (void)read(fd, rbuf, sizeof(rbuf));
                close(fd);
            }
            snprintf(fpath, sizeof(fpath), "/proc/%s/fd/%s", pid, de->d_name);
            (void)readlink(fpath, lbuf, sizeof(lbuf));
        }
        closedir(d);
    }
}
CEOF
cc -O2 -o "$LOOKER" "$LOOKER.c" || exit 1

run_one() {
    local suite=$1 style=$2 pool=$3 looker=$4 files=$5 agents=$6 calls=$7 hot=$8 pause=$9 gap=${10} busy=${11} r=${12}
    local D="$S/run-${suite}-r${r}"
    sudo rm -rf "$D" "$D.log" "$D.missing"
    mkdir -p "$D"
    "$B" seed "$D" "$files" >/dev/null
    local wenv=(SWARM_SHARDS="$SHARDS")
    [ -n "$CHAOS_DROP" ] && wenv+=(CHAOS_DROP="$CHAOS_DROP")
    [ -n "$CHAOS_SEED" ] && wenv+=(CHAOS_SEED="$CHAOS_SEED")
    sudo env "${wenv[@]}" "$B" watch "$D" >"$D.log" 2>&1 &
    local dpid=$!
    for _ in $(seq 1 300); do
        grep -q "swarmd: watching" "$D.log" 2>/dev/null && break
        sleep 0.05
    done
    if ! grep -q "swarmd: watching" "$D.log" 2>/dev/null; then
        echo "$suite r$r NOT_RUN $(head -1 "$D.log")"
        sudo pkill -f "^[^ ]*swarmd watch $D\$" 2>/dev/null || true
        wait "$dpid" 2>/dev/null || true
        return 0
    fi

    local bpids=""
    if [ "$busy" -gt 0 ]; then
        for _ in $(seq 1 "$busy"); do
            timeout 180 sh -c 'while :; do :; done' &
            bpids="$bpids $!"
        done
    fi

    local out_f="$S/out-${suite}-r${r}.txt"
    if [ "$pool" = "1" ]; then
        env POOL=1 PAUSE_MS="$pause" GAP_MS="$gap" timeout 180 "$B" hammer "$D" "$agents" "$calls" "$hot" "$style" >"$out_f" 2>&1 &
    else
        env PAUSE_MS="$pause" GAP_MS="$gap" timeout 180 "$B" hammer "$D" "$agents" "$calls" "$hot" "$style" >"$out_f" 2>&1 &
    fi
    local hpid=$!
    local lp1="" lp2=""
    if [ "$looker" = "1" ]; then
        sleep 0.05
        local tpid
        tpid=$(pgrep -P "$hpid" 2>/dev/null | head -1)
        [ -z "$tpid" ] && tpid=$hpid
        "$LOOKER" "$tpid" & lp1=$!
        "$LOOKER" "$tpid" & lp2=$!
    fi
    wait "$hpid"
    local code=$?
    if [ -n "$bpids" ]; then
        kill $bpids 2>/dev/null || true
        wait $bpids 2>/dev/null || true
    fi
    if [ -n "$lp1" ]; then
        kill "$lp1" "$lp2" 2>/dev/null || true
        wait "$lp1" "$lp2" 2>/dev/null || true
    fi
    local out
    out=$(tr '\n' ' ' <"$out_f")
    rm -f "$out_f"

    sudo pkill -f "^[^ ]*swarmd watch $D\$" 2>/dev/null || true
    wait "$dpid" 2>/dev/null || true

    local rescued reasons no_holder conflicts panics checks
    rescued=$(grep -c "swarmd: rescued dropped close" "$D.log" 2>/dev/null || true)
    reasons=$(grep "swarmd: rescued dropped close" "$D.log" 2>/dev/null | sed -n 's/.*(\([^)]*\)).*/\1/p' | sort | uniq -c | tr '\n' ',' | sed 's/,$//' || true)
    no_holder=$(grep -c "close without holder" "$D.log" 2>/dev/null || true)
    conflicts=$(grep -c "CONFLICT" "$D.log" 2>/dev/null || true)
    panics=$(grep -c "panicked" "$D.log" 2>/dev/null || true)
    checks=$(grep -hc " CHECK " "$D.log" "$D/.git/swarmd/log" 2>/dev/null | awk '{s+=$1} END{print s+0}')

    printf '%-14s r%-2d exit=%d %s rescued=%d [%s] no_holder=%d conflicts=%d panics=%d check=%d\n' \
        "$suite" "$r" "$code" "$out" "$rescued" "${reasons:-none}" "$no_holder" "$conflicts" "$panics" "$checks" \
        | tee -a "$LOG"

    local bad=0
    if [ "$code" != 0 ] || [ -e "$D.missing" ] || [ "$panics" -gt 0 ] || [ "$checks" -gt 0 ] || echo "$out" | grep -qE 'LOST=[1-9]|duplicated=[1-9]|markers=[1-9]|emptied=[1-9]|UNFINISHED'; then
        bad=1
    fi
    if [ "$bad" = 1 ]; then
        local dest="$BAD/s60-${suite}-r${r}"
        sudo rm -rf "$dest" "$dest.log" "$dest.missing"
        sudo mv "$D" "$dest"
        sudo mv "$D.log" "$dest.log"
        [ -e "$D.missing" ] && sudo mv "$D.missing" "$dest.missing"
        echo "  KEPT $dest"
        return 1
    else
        sudo rm -rf "$D" "$D.log" "$D.missing"
    fi
}

export -f run_one
export B S BAD SHARDS LOOKER LOG CHAOS_DROP CHAOS_SEED

rc=0
for spec in \
    "claude claude 0 0 200 64 160 200 20 2 0" \
    "rename-p1 rename 1 0 200 64 160 200 20 2 0" \
    "mixed-p1 mixed 1 0 200 64 160 200 20 2 0" \
    "claude-look claude 0 1 200 64 160 200 20 2 0" \
    "rename-p1-look rename 1 1 200 64 160 200 20 2 0" \
    "mixed-p1-look mixed 1 1 200 64 160 200 20 2 0" \
    "claude-1000 claude 0 0 500 1000 3 500 1000 150 0" \
    "rename-p1-busy rename 1 0 200 64 160 200 20 2 $BUSY" \
    "mixed-p1-busy mixed 1 0 200 64 160 200 20 2 $BUSY" \
    "claude-busy claude 0 0 200 64 160 200 20 2 $BUSY"
do
    set -- $spec
    suite=$1; style=$2; pool=$3; looker=$4; files=$5; agents=$6; calls=$7; hot=$8; pause=$9; gap=${10}; busy=${11}
    if [ -n "$SUITES" ] && [[ " $SUITES " != *" $suite "* ]]; then
        continue
    fi
    for r in $(seq 1 "$ROUNDS"); do
        if [ -n "$LOCK" ]; then
            flock -o "$LOCK" bash -c 'run_one "$@"' _ "$suite" "$style" "$pool" "$looker" "$files" "$agents" "$calls" "$hot" "$pause" "$gap" "$busy" "$r" || rc=1
        else
            run_one "$suite" "$style" "$pool" "$looker" "$files" "$agents" "$calls" "$hot" "$pause" "$gap" "$busy" "$r" || rc=1
        fi
    done
done
exit "$rc"
