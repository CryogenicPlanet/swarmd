#!/usr/bin/env bash
# What the open-pause costs ordinary work. Usage: cost.sh <project copy source> <scratch>
: "${2:?scratch folder}"
[ -d "$1" ] && [ -d "$2" ] || { echo "usage: cost.sh <project> <scratch dir>" >&2; exit 1; }
B=$(cd "$(dirname "$0")/.." && pwd)/target/release/swarmd; P=$(realpath "$2")/costp; sudo rm -rf "$P"; mkdir -p "$P"; cp -a --reflink=auto "$1/." "$P/"; cd "$P" || exit 1
t() { local a=(); for i in $(seq 15); do s=$(date +%s%N); "$@" >/dev/null 2>&1; a+=($((($(date +%s%N)-s)/10000))); done; printf '%s\n' "${a[@]}" | sort -n | sed -n 8p; }
hand() { for f in $(git ls-files | head -200); do read -r x <"$f"; done; }
run() { # name cmd...
  n=$1; shift; "$@" >/dev/null 2>&1; o1=$(t "$@"); sudo "$B" watch "$P" >"$P.log" 2>&1 & sleep 1.2; grep -q "watching $P ([1-9]" "$P.log" || { echo "daemon is not watching $P" >&2; exit 1; }; rss=$(awk '/VmRSS/{printf "%.0f",$2/1024}' /proc/$(pgrep -f "^[^ ]*swarmd watch $P\$" | head -1)/status); on=$(t "$@"); sudo pkill -f "^[^ ]*swarmd watch $P\$"; wait 2>/dev/null; o2=$(t "$@")
  echo "$n off=$o1 on=$on off_again=$o2 rss=$rss" | awk '{split($2,a,"=");split($3,b,"=");split($4,c,"=");m=(a[2]+c[2])/2;printf "%-22s off %.2f ms  on %.2f ms  off %.2f ms  ratio %.2fx  daemon %s MB\n",$1,a[2]/100,b[2]/100,c[2]/100,b[2]/m,substr($5,5)}'
}
echo "$(git ls-files | wc -l) tracked files, $(find . -type f | wc -l) in all"
run rg_all rg -uu xyzzy .
run rg_tracked rg xyzzy .
run git_status git status
run read_200_serial hand
save200() { mkdir -p t; for i in $(seq 200); do echo "x $i" >t/f$i.tmp; done; for i in $(seq 200); do echo "y $i" >t/f$i.tmp; done; }
run save_400_serial save200
[ -d node_modules/mocha ] && run mocha_tests npx mocha --require test/support/env --reporter dot test/ test/acceptance/
sudo rm -rf "$P" "$P.log"
