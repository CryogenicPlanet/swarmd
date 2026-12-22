#!/usr/bin/env bash
# Kill and freeze the daemon mid-swarm, run by systemd with the settings of
# service/swarmd@.service as a temporary unit (nothing is installed).
# Usage: service.sh <scratch dir>
H=$(cd "$(dirname "$0")/.." && pwd); B=$H/target/release/swarmd; mkdir -p "${1:?scratch folder}"; S=$(realpath "$1"); U=swarmd-lab-test
props=(); while IFS= read -r l; do props+=(-p "$l"); done < <(sed -n '/^\[Service\]/,/^\[Install\]/p' "$H/service/swarmd@.service" | grep -E '^[A-Z][A-Za-z]+=' | grep -v ExecStart)
for how in none KILL STOP; do D=$S/svc; sudo rm -rf "$D" "$D.missing"; mkdir -p "$D"; "$B" seed "$D" 4
sudo systemd-run -q --unit=$U -p StartLimitIntervalSec=0 "${props[@]}" "$B" watch "$D" || exit 1
echo -n "signal $how x3: "; PAUSE_MS=300 "$B" hammer "$D" 32 40 4 inplace >"$D.out" & h=$!
python3 - "$D" >"$D.lat" <<'P' &
import sys,time,glob
end=time.time()+12; worst=0
while time.time()<end:
    for f in glob.glob(sys.argv[1]+"/src/f*.rs"):
        t=time.time(); open(f).read(); worst=max(worst,time.time()-t)
    time.sleep(.02)
print("longest any read was blocked %.2f s"%worst)
P
l=$!; for k in 1 2 3; do sleep 3.2; [ $how = none ] || sudo systemctl kill -s SIG$how $U; done
wait $h; wait $l; tr '\n' ' ' <"$D.out"; cat "$D.lat"; echo "   restarts: $(systemctl show -p NRestarts --value $U)  state: $(systemctl is-active $U)"
sudo systemctl stop $U 2>/dev/null; sudo systemctl reset-failed $U 2>/dev/null; done
