#!/usr/bin/env bash
# Prove OwedWrites rescues randomly dropped FAN_CLOSE_WRITE events (chaos feature)
# across inplace, rename, mixed POOL=1, and claude (10,240 edits each).
# Usage: chaos.sh <chaos-swarmd-bin> <scratch-dir>
set -u

B=${1:?chaos swarmd binary}
S=${2:?scratch dir}
DROP=${CHAOS_DROP:-20}
SEED=${CHAOS_SEED:-42}
SHARDS=${SWARM_SHARDS:-16}
LOCK=${LOCK:-}

mkdir -p "$S"
S=$(realpath "$S")
B=$(realpath "$B")
LOG=${LOG:-$S/chaos.log}
mkdir -p "$(dirname "$LOG")"

run_one() {
    local mode=$1 style=$2 pool=$3
    local D="$S/${mode}-s${SEED}-d${DROP}"
    sudo rm -rf "$D" "$D.log" "$D.missing"
    mkdir -p "$D"
    "$B" seed "$D" 200 >/dev/null
    sudo env SWARM_SHARDS="$SHARDS" CHAOS_DROP="$DROP" CHAOS_SEED="$SEED" "$B" watch "$D" >"$D.log" 2>&1 &
    local dpid=$!
    for _ in $(seq 1 300); do
        grep -q "swarmd: watching" "$D.log" 2>/dev/null && break
        sleep 0.05
    done
    if ! grep -q "swarmd: watching" "$D.log" 2>/dev/null; then
        echo "FAIL $mode: daemon did not start ($(head -1 "$D.log"))"
        sudo pkill -f "^[^ ]*swarmd[^ ]* watch $D\$" 2>/dev/null || true
        wait "$dpid" 2>/dev/null || true
        return 1
    fi
    if ! grep -q "swarmd: chaos seed=" "$D.log" 2>/dev/null; then
        echo "FAIL $mode: binary was not built with --features chaos"
        sudo pkill -f "^[^ ]*swarmd[^ ]* watch $D\$" 2>/dev/null || true
        wait "$dpid" 2>/dev/null || true
        return 1
    fi

    local out
    if [ "$pool" = "1" ]; then
        out=$(env POOL=1 PAUSE_MS=20 GAP_MS=2 timeout 180 "$B" hammer "$D" 64 160 200 "$style" 2>&1)
    else
        out=$(env PAUSE_MS=20 GAP_MS=2 timeout 180 "$B" hammer "$D" 64 160 200 "$style" 2>&1)
    fi
    local code=$?
    sleep 1
    sudo pkill -f "^[^ ]*swarmd watch $D\$" 2>/dev/null || true
    wait "$dpid" 2>/dev/null || true

    local seed_line stats_line dropped_owed conflicts panics checks
    seed_line=$(grep -m1 "swarmd: chaos seed=" "$D.log" || true)
    stats_line=$(grep "swarmd: chaos stats" "$D.log" | tail -1 || true)
    dropped_owed=$(grep -c "swarmd: dropped owed close" "$D.log" || true)
    conflicts=$(grep -c "CONFLICT" "$D.log" || true)
    panics=$(grep -c "panicked" "$D.log" || true)
    checks=$(grep -hc " CHECK " "$D.log" "$D/.git/swarmd/log" 2>/dev/null | awk '{s+=$1} END{print s+0}')

    echo "=== $mode (exit=$code) ==="
    echo "  hammer: $out"
    echo "  $seed_line"
    echo "  $stats_line"
    echo "  dropped_owed=$dropped_owed conflicts=$conflicts panics=$panics check=$checks"

    local ok=1
    if [ "$code" != 0 ] || [ -e "$D.missing" ] || [ "$panics" -gt 0 ] || [ "$conflicts" -gt 0 ] || [ "$dropped_owed" -gt 0 ] || [ "$checks" -gt 0 ] \
       || echo "$out" | grep -qE 'LOST=[1-9]|duplicated=[1-9]|markers=[1-9]|emptied=[1-9]|UNFINISHED'; then
        ok=0
    fi
    # Check exact accounting: dropped + real == rescued + covered (and replaced=0, failed=0, pending=0).
    if [ -n "$stats_line" ]; then
        local dropped real rescued covered replaced failed pending
        dropped=$(sed -n 's/.*dropped=\([0-9]*\).*/\1/p' <<<"$stats_line")
        real=$(sed -n 's/.*real=\([0-9]*\).*/\1/p' <<<"$stats_line")
        rescued=$(sed -n 's/.*rescued=\([0-9]*\).*/\1/p' <<<"$stats_line")
        covered=$(sed -n 's/.*covered=\([0-9]*\).*/\1/p' <<<"$stats_line")
        replaced=$(sed -n 's/.*replaced=\([0-9]*\).*/\1/p' <<<"$stats_line")
        failed=$(sed -n 's/.*failed=\([0-9]*\).*/\1/p' <<<"$stats_line")
        pending=$(sed -n 's/.*pending=\([0-9]*\).*/\1/p' <<<"$stats_line")
        if [ $((dropped + real)) -ne $((rescued + covered + replaced + failed + pending)) ] || [ "$failed" -ne 0 ] || [ "$pending" -ne 0 ]; then
            echo "  ACCOUNTING MISMATCH: dropped=$dropped real=$real rescued=$rescued covered=$covered replaced=$replaced failed=$failed pending=$pending"
            ok=0
        fi
    else
        echo "  MISSING chaos stats line"
        ok=0
    fi

    local verdict="FAIL"
    [ "$ok" = 1 ] && verdict="PASS"
    printf '%-10s seed=%-3s drop=1/%-2s exit=%d %s | %s | dropped_owed=%d conflicts=%d panics=%d %s\n' \
        "$mode" "$SEED" "$DROP" "$code" "$out" "${stats_line:-no-stats}" "$dropped_owed" "$conflicts" "$panics" "$verdict" >> "$LOG"

    if [ "$ok" = 1 ]; then
        echo "  PASS $mode"
        sudo rm -rf "$D" "$D.log" "$D.missing"
        return 0
    else
        echo "  FAIL $mode (kept $D and $D.log)"
        return 1
    fi
}

export -f run_one
export B S DROP SEED SHARDS LOG

rc=0
for spec in "inplace inplace 0" "rename rename 0" "mixed-p1 mixed 1" "claude claude 0"; do
    set -- $spec
    if [ -n "$LOCK" ]; then
        flock -o "$LOCK" bash -c 'run_one "$@"' _ "$1" "$2" "$3" || rc=1
    else
        run_one "$1" "$2" "$3" || rc=1
    fi
done
exit "$rc"
