# Self-update check

`self_update.py` proves that a real built program updates itself: it checks for an update,
downloads it, verifies it, swaps its files, restarts as the new version, and tidies up after
itself. It also proves that a real built program refuses a bad update and keeps running as it
was. CI runs it on Linux, Windows and macOS (`.github/workflows/self-update.yml`) whenever a
change touches the updater, packaging, the build, this folder or `tests/desktop` (the window
drivers), and on every push to main.

Nothing is published. No real release, signing key or secret is used.

## Running it

You need Rust, Python 3 and OpenSSL 3 on the path. On macOS the system `openssl` cannot sign
the key type used, so the check uses Homebrew's `openssl@3` when it is installed.

    python3 tests/update/self_update.py
    python3 tests/update/self_update.py --case update --keep
    python3 tests/update/self_update.py --versions 0.0.1-alpha.40 0.1.0

It prints one line, such as `self-update linux-x64: 4 of 4 cases passed`, and exits 0. On a
failure it names the step and the case, for example
`self-update windows-x64: FAILED at cleanup in update-pair: ...`, then prints that case's reports,
and exits 1.

- `--case NAME` runs only that case. Give it more than once for several.
- `--versions OLD NEW` updates from and to other versions, for example from an alpha to a
  stable release.
- `--keep` keeps the scratch folder and prints where it is. The keys are always removed.
- `--skip-build OLD NEW` uses two folders that already hold test builds of 0.0.1-alpha.1 and
  0.1.0, instead of building them (two release builds take a few minutes).

## The window cases

`window-accept`, `window-skip` and `window-later` run the old build in its real window, set to
check for updates at start, against the same local feed. A driver finds the update strip by its
screen reader text and clicks it: Update then Restart now (accept), Skip this version (skip), or
Update then Later (later). The script then checks the files: the new build on disk for accept
and later, the old one for skip, and nothing left behind.

They run by default on Windows, with `tests/desktop/windows_update.py`, and on macOS, with
`tests/desktop/mac_update.py` (System Events; it runs the plain test binary, and swapping the signed
`.app` bundle stays a hand check because it needs Apple's notarization verdict). On Linux, rehearse the
same flow in the virtual screen (needs docker):

    python3 tests/update/self_update.py --case window-accept --window-driver tests/update/window_linux.py

## How it works

1. It builds the program twice with `--features update-test-feed`, as 0.0.1-alpha.1 (old) and
   0.1.0 (new), so CI proves on each platform that an alpha updates to a stable release. For `update-alpha`
   it builds a third time, as 0.0.1-alpha.2.
2. It makes two throwaway Ed25519 keys, packages the new build under the release file names, and
   signs the manifest with the real `packaging/sign-update.sh`.
3. It serves a GitHub-like release listing and the files from 127.0.0.1 on a free port.
4. It copies the old build into an install folder and runs it with `--test-update <report>`,
   pointed at that feed and key. The program checks, installs and restarts through the same calls
   the update prompt makes, and writes one line per step.
5. The program it restarts writes a start report (version, path, pid, and whether `.old` files
   are left) and exits.

Only test builds read `LINECON_TEST_UPDATE_FEED` and `LINECON_TEST_UPDATE_KEY`, and only they
know `--test-update`. Their `--version` ends in `(update-test-feed)`. Release builds carry none of
this, and `packaging/no-test-feed.sh` refuses a release that does; the workflow checks it
refuses the test build too. It also refuses a build with the engine's `test-hooks` feature.

## What each case proves

| Case | Proves |
|---|---|
| `update` | The old program updates to the new one, restarts as the new version from the same path, and no `.old` file is left. On Windows both programs are installed, and the window program updates both. |
| `update-alpha` | The old program updates to the next alpha, 0.0.1-alpha.2, as `update` does to 0.1.0. Left out with `--versions`. |
| `update-pair` | Windows only. Started from `linecon-cli.exe`, the update replaces both programs. |
| `update-window-only` | Windows only. With only `linecon.exe` installed, the update replaces it and adds no console program. |
| `wrong-key` | A manifest signed with another key is refused at the check. Nothing is downloaded, the program is unchanged, and nothing restarts. |
| `bad-hash` | A download that does not match its signed checksum is refused. The program is unchanged, and nothing restarts. |
| `fails-trial` | A new program that does not start properly is put back. The old program is left as it was. |

Skipping a step makes the check fail. Each of these changes to the code was made in turn, and
the check failed at the step named:

| Change | Fails at |
|---|---|
| The swap returns before moving any file | `swap` in `update` |
| The restart does nothing | `restart` in `update` |
| The new program does not tidy up | `cleanup` in `update` |
| The signature is not checked | `verify` in `wrong-key` |
| The checksum is not checked | `verify` in `bad-hash` |
| The new program's version is not checked | `swap` in `fails-trial` |

## A real update from a real release (Linux)

    python3 tests/update/real_update_linux.py v0.0.1-alpha.35 v0.0.1-alpha.36

Downloads the old release's Linux program into a scratch folder, runs it in the `tests/gui` desktop
container (8 GB cap, empty home, host network), answers the first-run question, takes the update the
real GitHub feed offers through the real window (offer, download, verify, Restart), and checks that
the program on disk is byte for byte the new release's file, no `.old` is left and a new process
started. It needs `gh`, Docker and the network, so CI does not run it: run it once per release,
after the tag. A release build cannot be pointed at a test feed, so a refused signature on a real
install is the `wrong-key` case above, run on a test build of the same source.

## What is still checked by hand

- The macOS app bundle. CI updates the bare program; replacing `linecon0.app` is checked by hand
  before a release.
- Real GitHub hosting and TLS in CI. The feed here is plain HTTP on this machine. `real_update_linux.py` covers it on Linux by hand.
- The update prompt clicked by a person: the offer, the progress bar, Restart now.
