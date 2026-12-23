#!/usr/bin/env bash
# Many short stress runs side by side, each with its own directory and daemon.
# DEBUG=1 logs every step, but then swarmd picks the starting version the slow way, not as it usually does.
# Usage: soak.sh <scratch dir> <rounds> <parallel> [styles...]   (runs that lose, double or do not finish are kept)
: "${1:?scratch folder}"
B=$(cd "$(dirname "$0")/.." && pwd)/target/release/swarmd; S=$1 rounds=$2 par=$3; shift 3
styles=("$@"); [ $# = 0 ] && styles=(rename inplace mixed churn edit edit-few edit-tool rename-slow inplace-slow rename-flat rename-tool inplace-tool mixed-tool3s churn-tool rename-tool3s)
mkdir -p "$S"; S=$(realpath "$S"); sudo -n true || exit 1; export B S
one() { # style-variant round
  D=$S/$1-$2; style=${1%%-*}; calls=20
  case $1 in *-slow) export GAP_MS=300 PAUSE_MS=1; calls=10;; *-flat) export PAUSE_MS=1; calls=10;; *-few) export AGENTS=2 PAUSE_MS=1; calls=40;; *-long) export GAP_MS=3000 PAUSE_MS=1; calls=4;;
    *-tool) export TOOLS=1 GAP_MS=800 PAUSE_MS=1; calls=8;; *-tool3s) export TOOLS=1 GAP_MS=3000 PAUSE_MS=1; calls=4;; esac
  sudo rm -rf "$D" "$D.missing"; mkdir -p "$D"; [ "${DAEMON:-1}" = 1 ] || mkdir -p "$D/.git/swarmd"; "$B" seed "$D" 4
  [ "${DAEMON:-1}" = 1 ] && sudo env SWARM_TRACE=1 ${DEBUG:+SWARM_DEBUG=1} "$B" watch "$D" >"$D.log" 2>&1 &
  [ "${DAEMON:-1}" = 1 ] && for i in {1..300}; do grep -q "swarmd: watching" "$D.log" 2>/dev/null && break; sleep 0.1; done
  [ "${DAEMON:-1}" = 1 ] && ! grep -q "swarmd: watching" "$D.log" && { echo "$1 NOT RUN, no daemon: $(head -1 "$D.log")"; return; }
  out=$(timeout 150 "$B" hammer "$D" "${AGENTS:-32}" $calls 4 "$style"); code=$?
  sudo pkill -f "^[^ ]*swarmd watch $D\$"; wait 2>/dev/null
  checks=$(grep -hc " CHECK " "$D.log" "$D/.git/swarmd/log" 2>/dev/null | awk '{s+=$1} END{print s+0}')
  printf '%-13s %s check=%d\n' "$1" "$out" "$checks"
  grep -h panicked -A1 "$D.log"
  [ -e "$D.missing" ] || [ $code != 0 ] || [ "$checks" -gt 0 ] || grep -qE 'duplicated=[1-9]|back=[1-9]|UNFINISHED' <<<"$out" || sudo rm -rf "$D" "$D.log"
}
export -f one
out=$(for r in $(seq "$rounds"); do for s in "${styles[@]}"; do echo "$s $r"; done; done | xargs -P "$par" -L1 bash -c 'x=$(one "$0" "$1"); echo "$x"')
echo "$out" | awk '/LOST/{for(i=1;i<=NF;i++){split($i,a,"=");v[a[1]]=a[2]} n[$1]++;e[$1]+=v["edits"];l[$1]+=v["LOST"];k[$1]+=v["kept-aside"];d[$1]+=v["duplicated"];z[$1]+=v["back"];c[$1]+=v["check"]; if(v["LOST"]>0)b[$1]++} !/LOST/{print}
 END{for(s in n)printf "%-13s runs=%d edits=%d LOST=%d (in %d runs) kept-aside=%d duplicated=%d back=%d check=%d\n",s,n[s],e[s],l[s],b[s],k[s],d[s],z[s],c[s]}' | sort
! grep -qE 'check=[1-9]' <<<"$out"
