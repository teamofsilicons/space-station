"""What `two-copies.sh --keep` starts, for as long as a `with` lasts."""
import contextlib, json, os, signal, subprocess, sys

import two_copies as pods

SCRIPT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "two-copies.sh")


@contextlib.contextmanager
def two_copies():
    """The two copies, and where the stand-in for Accounts answers."""
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    said = json.loads(subprocess.run([SCRIPT, "--keep"], stdout=subprocess.PIPE, text=True, check=True).stdout.splitlines()[-1])
    pods.NAME, pods.Copy.env = said["name"], said["env"]
    try:
        copies = [pods.Copy(pods.docker("inspect", "-f", "{{.Config.Image}}", f"{pods.NAME}-{name}"), name) for name in ("one", "two")]
        for copy in copies:
            copy.port = int(said[copy.name].rsplit(":", 1)[1])
        yield *copies, said["accounts"]
    finally:
        pods.remove(pods.NAME)
