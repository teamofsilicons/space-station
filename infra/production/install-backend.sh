#!/bin/bash
set -euo pipefail
# Makes the backend executable shipped in this release the running API: the one it replaces is kept
# as .previous, the service restarts, and the API must answer /api/health within a minute or the
# previous executable goes back in. `install-backend.sh --rollback` puts .previous back by hand.
# Run as root on the API host from an unpacked release. Nothing is compiled here.
bin=/opt/space-station/bin
release=$(cd "$(dirname "$0")/../.." && pwd)
# The git revision of what is running, as the manual cutover recorded it; it follows the executable.
revision=/opt/space-station/deployed-revision
contract=/opt/space-station/deployed-auth-contract

healthy() {
  for _ in $(seq 1 60); do
    if curl -fs --max-time 2 http://127.0.0.1:8080/api/health >/dev/null; then return 0; fi
    sleep 1
  done
  return 1
}
# Replace atomically: a half-copied executable is never the one systemd starts.
put() {
  install -m 0755 "$1" "$bin/space-station-backend.new"
  mv "$bin/space-station-backend.new" "$bin/space-station-backend"
}
restore() {
  [ -x "$bin/space-station-backend.previous" ] || return 1
  # Accounts sessions and ownership must never be read by an old IAM executable.
  if [ "$(cat "$contract.previous" 2>/dev/null || true)" != accounts-1 ]; then
    printf 'Refusing rollback across the Accounts boundary; deploy a repaired Accounts build\n' >&2
    return 1
  fi
  put "$bin/space-station-backend.previous"
  if [ -f "$revision.previous" ]; then cp -p "$revision.previous" "$revision"; fi
  cp -p "$contract.previous" "$contract"
  systemctl restart space-station
  healthy
}

if [ "${1:-}" = --rollback ]; then
  if restore; then printf 'Rolled back to the previous executable\n'; sha256sum "$bin/space-station-backend"; exit 0; fi
  printf 'No healthy previous executable to roll back to\n' >&2
  exit 1
fi

mkdir -p "$bin"
# The stores first, while the running version carries on: a migration only adds. One that fails ends
# here, and nothing was changed.
install -m 0755 "$release/space-station-backend" "$bin/space-station-backend.new"
systemd-run --quiet --wait --pipe --collect --property=User=spacestation \
  --property=EnvironmentFile=/etc/space-station/runtime.env "$bin/space-station-backend.new" migrate
if [ -x "$bin/space-station-backend" ]; then cp -p "$bin/space-station-backend" "$bin/space-station-backend.previous"; fi
if [ -f "$revision" ]; then cp -p "$revision" "$revision.previous"; fi
if [ -f "$contract" ]; then cp -p "$contract" "$contract.previous"; else rm -f "$contract.previous"; fi
put "$release/space-station-backend"
printf 'accounts-1\n' > "$contract"
systemctl daemon-reload
systemctl enable space-station
systemctl restart space-station
if healthy; then
  cp "$release/REVISION" "$revision"
  printf 'Running %s\n' "$(cat "$revision")"
  sha256sum "$bin/space-station-backend"
  exit 0
fi
tail -n 80 /var/log/space-station/api.log 2>/dev/null || journalctl --no-pager -u space-station -n 80 || true
if restore; then
  printf 'The new executable was not healthy; the previous one is running again\n' >&2
else
  printf 'The new executable was not healthy and there is no healthy previous one\n' >&2
fi
exit 1
