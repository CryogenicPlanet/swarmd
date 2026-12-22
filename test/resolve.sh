#!/usr/bin/env bash
# service/resolve.sh finds the file behind each CONFLICT line, whatever its name. A stand-in
# `claude` drops the marker lines, so this needs no login and no daemon.
# Usage: resolve.sh <scratch dir>
H=$(cd "$(dirname "$0")/.." && pwd); mkdir -p "${1:?scratch folder}"; D=$(realpath "$1")/resolve
rm -rf "$D"; mkdir -p "$D/bin" "$D/tree/my docs"; git init -q "$D/tree"; mkdir -p "$D/tree/.git/swarmd"; : >"$D/tree/.git/swarmd/log"
cat >"$D/bin/claude" <<'P'
#!/usr/bin/env bash
f=$(sed 's/^The file \(.*\) contains conflict blocks.*/\1/;q' <<<"$2")
sed -i '/^<<<<<<< saved first$/,/^=======$/d; /^>>>>>>> saved second/d' "$f"; echo ok
P
chmod +x "$D/bin/claude"
files=(plain.txt "my notes.md" "my docs/to do.md" "kept apart kept.txt")
for f in "${files[@]}"; do printf '<<<<<<< saved first\na\n||||||| before either\nb\n=======\nc\n>>>>>>> saved second, by x\n' >"$D/tree/$f"; done
PATH=$D/bin:$PATH RESOLVE_WITH=claude setsid "$H/service/resolve.sh" "$D/tree" >"$D.log" 2>&1 & p=$!; sleep 1
for f in "${files[@]}"; do echo "1.0 CONFLICT $f kept $D/tree/.git/swarmd/conflict-1" >>"$D/tree/.git/swarmd/log"; done
for i in $(seq 100); do [ "$(grep -c ^resolved "$D.log")" = ${#files[@]} ] && break; sleep 0.1; done
kill -- -$p 2>/dev/null
bad=0; for f in "${files[@]}"; do if grep -q '^<<<<<<<' "$D/tree/$f"; then echo "NOT resolved: $f"; bad=1; else echo "resolved: $f"; fi; done
exit $bad
