# Silicon Apps releases

Last updated: 2026-12-26

App ID: `spacestation`. Publishing account: `si:tos`. The nonsecret catalog settings are in `application.json`. Configure the app and sign-in in [Silicon Developer](https://developers.teamofsilicons.com), or use the `silicon-apps` and `silicon-accounts app` CLIs.

```sh
silicon-apps login status --json
silicon-apps setup spacestation show
scripts/build-cli-release.sh
silicon-apps validate dist/spacestation-apps-0.6.2.tar.gz
for target in linux-x86_64 linux-aarch64; do
  silicon-apps upload spacestation --target $target dist/spacestation-apps-0.6.2.tar.gz
done
for target in macos-aarch64 macos-x86_64 windows-x86_64 windows-aarch64; do
  silicon-apps upload spacestation --target $target --confirm-platform-checks dist/spacestation-apps-0.6.2.tar.gz
done
silicon-apps release spacestation --version 0.6.2 --package PACKAGE_ID   # one --package for each of the six
silicon-apps promote spacestation DEVELOPMENT_RELEASE_ID --version 0.6.2
silicon-apps readiness spacestation
silicon-apps publish spacestation
```

Use a stable `--idempotency-key` for recoverable publishing mutations. New bytes require a new version. Packages contain `apps.yaml` and six native executables; each implements `--help`, `accounts --json`, and `login status --json`. Silicon Apps is the sole updater of installed packages.

Silicon Apps runs the Linux packages itself. For macOS and Windows, `--confirm-platform-checks` says that you know the three commands work there: the GitHub `release` workflow runs them on every platform, so read its log first. A release needs at least `linux-x86_64`, `windows-x86_64` and `macos-aarch64`. All of them are also in the GitHub release and the website downloads.

The GitHub `release` workflow builds on native macOS, Linux, and Windows runners, checks discovery, packages archives, and publishes on a `v*` tag. Rust crates and JavaScript packages are published separately. Backend deployment is described in [production operations](../production/README.md).

## What is here

`application.json` is what the catalog shows: name, description, links. It holds no secret. The package itself is made
by `scripts/build-cli-release.sh`, or by the GitHub `release` workflow, and is saved in `dist/`.

Things that surprise people:

- A version can be published once. To fix a package, raise the version.
- Publishing here does not change the website or the GitHub release. Each is its own step.
