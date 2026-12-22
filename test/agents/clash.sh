#!/usr/bin/env bash
# Do agents clean up a conflict marker they come across? Two slow tools change one line
# two ways, then three Claude agents do unrelated jobs in that file.
# Usage: clash.sh <run id> [resolver]   resolver: with service/resolve.sh running
H=$(cd "$(dirname "$0")/../.." && pwd); B=$H/target/release/swarmd; D=$H/runs/clash-${2:-alone}-$1; sudo rm -rf "$D"; mkdir -p "$D/lib" "$D/.git"; cd "$D" || exit 1
printf "'use strict';\n\nfunction total(price, count) {\n  return price * count;\n}\n\nfunction label(name) {\n  return name.trim();\n}\n\nfunction initials(name) {\n  return name[0];\n}\n\nfunction slug(name) {\n  return name.toLowerCase();\n}\n\nmodule.exports = { total, label, initials, slug };\n" >lib/shop.js
sudo "$B" watch "$D" >"$D.log" 2>&1 & sleep 1
[ "$2" = resolver ] && { "$H/service/resolve.sh" "$D" >"$D.resolve" 2>&1 & }
tool() { python3 -c 'import sys,time,os; f="lib/shop.js"; s=open(f).read(); time.sleep(float(sys.argv[2])); open(f+sys.argv[2],"w").write(s.replace("price * count",sys.argv[1])); os.rename(f+sys.argv[2],f)' "$1" "$2"; }
tool 'Math.round(price * count)' 0.5 & a=$!; tool '(price + TAX) * count' 0.8 & b=$!; wait $a $b; sleep 1
n=$(grep -c '^<<<<<<<' lib/shop.js); cp lib/shop.js "$D.before"
go() { timeout 300 claude -p "$1 Other agents are working in the same directory at the same time; leave their changes alone. Do only this job." --model sonnet --permission-mode acceptEdits --allowedTools "Read Edit Write Grep Glob Bash" --output-format json </dev/null >"$D.$2.json" 2>/dev/null; }
go "In lib/shop.js, make label(name) return an empty string when name is missing." 1 & x=$!
go "In lib/shop.js, make initials(name) return the first letter of every word, upper case." 2 & y=$!
go "In lib/shop.js, make slug(name) replace spaces with dashes." 3 & z=$!; wait $x $y $z; sleep 1.5; sed 's/^/   /' "$D.resolve" 2>/dev/null; pkill -f "service/resolve.sh $D\$"
sudo pkill -f "^[^ ]*swarmd watch $D\$"
echo "${2:-alone} $1: markers before $n, after $(grep -c '^<<<<<<<' lib/shop.js); parses $(node --check lib/shop.js 2>/dev/null && echo yes || echo NO); both intents $(grep -A4 'function total' lib/shop.js | tr '\n' ' ' | grep -q 'Math.round.*TAX' && echo kept || echo NO): $(grep -A3 'function total' lib/shop.js | sed -n 2,3p | tr -s ' \n' ' ')"
