#!/bin/bash
# Builds the server's image and proves that two copies of it work as one. It needs Docker and Python 3,
# and leaves nothing behind but the image. `two-copies.sh NAME` tests an image that is there already.
set -euo pipefail
cd "$(dirname "$0")/../.."
image=${1:-space-station-pod}
if [ $# = 0 ]; then docker build --quiet --tag "$image" . >/dev/null; fi
exec python3 -u deploy/pods/two_copies.py "$image"
