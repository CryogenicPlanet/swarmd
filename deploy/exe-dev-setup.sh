#!/usr/bin/env bash
# Run on the VM from a swarmd source tree with a release build.
set -euo pipefail
unset CDPATH

if (( $# != 1 )) || [[ $1 == --help ]]; then
    echo "Usage: $0 PROJECT_DIR" >&2
    [[ ${1-} == --help ]] && exit 0
    exit 2
fi

root=$(cd -- "$(dirname -- "$0")/.." && pwd -P)
bin=$root/target/release/swarmd
unit=$root/service/swarmd@.service

cd -- "$1"
project=$(pwd -P)
if [[ $project == / || ! -w . ]]; then
    echo "Choose a writable project folder below /." >&2
    exit 1
fi
if [[ ! -x $bin || ! -f $unit ]]; then
    echo "Need target/release/swarmd and service/swarmd@.service in the source tree." >&2
    exit 1
fi

# Check that the VM runs systemd before installing anything.
systemctl show --property=Version --value
sudo install -D -m 0755 "$bin" /usr/local/bin/swarmd
sudo install -D -m 0644 "$unit" /etc/systemd/system/swarmd@.service
sudo systemctl daemon-reload
sudo /usr/local/bin/swarmd doctor
printf 'To start watching, run swarmd on %q\n' "$project"
