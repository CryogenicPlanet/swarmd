# No agent at all: 20 small programs edit one file at the same moment. It checks that the harness counts right, for free.
MODEL=none EFFORT=none
SKILL_DIR=.claude/skills/swarmd
version() { echo "20 small programs, no agent"; }
clean_home() { mkdir -p "$RUN/home"; }
start() {
  cat >/dev/null
  for i in $(seq -w 20); do
    python3 -c "
import time, os
f = 'interpreter.js'; time.sleep(int('$i') * .005)
def add(line):
    s = open(f).read(); time.sleep(.3)
    open(f + '.tmp$i', 'w').write(s.replace('var Interpreter = function', line + '\nvar Interpreter = function', 1)); os.rename(f + '.tmp$i', f)
mine = 'var feature$i = undefined; // feature $i'
add(mine); time.sleep(1)
if mine not in open(f).read(): add(mine)  # gone? then write it again, as an agent does
" & done; wait; sleep 1
}
