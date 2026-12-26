#!/bin/bash
# Proves that two copies of the server work as one. It needs Docker and Python 3.
#
#   two-copies.sh                 builds the image, runs the checks and removes everything but the image
#   two-copies.sh --keep          leaves two copies running for another test: one line of JSON says where they
#                                 and the stand-in for Accounts answer, and with which settings they run
#   two-copies.sh --remove NAME   removes those again, by the "name" in that line
#
# IMAGE=name uses an image that is there instead of building one.
set -euo pipefail
cd "$(dirname "$0")/../.."
if [ "${1:-}" = --remove ]; then exec python3 deploy/pods/two_copies.py "$@"; fi
if [ -z "${IMAGE:-}" ]; then docker build --quiet --tag space-station-pod . >&2; fi
exec python3 -u deploy/pods/two_copies.py "${IMAGE:-space-station-pod}" "$@"
