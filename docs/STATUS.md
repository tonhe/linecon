# Status

## Done
- Opening a session from the sidebar, a menu or the editor puts the keyboard in its terminal; a prompt that comes first keeps it until it closes.
- PuTTY shim and engine: SSH, Telnet, serial and raw through one event API.
- CI builds and tests macOS arm64/x64, Linux x64/arm64 and Windows x64.
- Releases are listed at https://github.com/tonhe/linecon/releases, newest first.
- Legacy test on both Linux runners against a Docker OpenSSH 6.7: group1-sha1, 3des-cbc,
  arcfour256, hmac-md5, ssh-dss, SHA-1 ssh-rsa, 1024-bit host keys and SSH-1.
- Negotiation failures report offered versus allowed.
- Session logs: on by default, as text without escape codes or as raw bytes, with a file name template, line
  stamps, connect and disconnect lines, daily, hourly or size rotation, and Log Session on an open tab. The Log
  folder field shows the real folder, has Browse and Open buttons, and says when the folder will not work.
- Session tree with inheritance and provenance, config persistence, portable mode. Rows copy, paste and duplicate
  (Ctrl+C / Ctrl+V or right-click). New sessions go beside the selected one and can pick or make their login.
- Terminal window: sidebar, tabs (drag or Ctrl+Shift+PageUp/PageDown to reorder), splits, palette, inspector, cards, themes and import, session
  logs, broadcast, search, auto-reconnect. Tested headlessly only.
- Move a tab to a new window: right-click the tab, the Window menu, the palette, or drag the tab out of its
  window. The tab keeps its connection and splits. Needs the GPU window. Tested headlessly only.
  The sidebar opens sessions in the main window; the palette, quick connect, the session manager
  and the macOS menu bar act on the window in front. Sessions open in any window are offered
  again next start, all in the main window.
  The palette, quick connect box, paste question, unlock box and other overlays open in that window too.
- Move a tab into another open window: right-click the tab, the Window menu or the palette, and
  pick the window by name. An extra window left with no tabs closes; the main window stays open.
  A tab can also be dragged onto another window's tab row, or anywhere over that window to go
  at the end of its row. Where the system does not say where windows are, as on Wayland, a
  dragged tab always opens a new window.
  Dropped near the edge of a pane, in its own window or another, a tab's panes split that pane
  on that side instead, and the tab closes. The half it will take is shaded while hovering.
  The macOS menu bar's Window menu has Move Tab to Window too, with one item for each other
  window, kept current as windows open and close. Tested headlessly only; the macOS menu itself
  is checked only by the macOS build so far.
  Panes not on screen in the window in front (windows behind it, tabs behind others) redraw
  their output about 20 times a second at most, so busy windows in the back do not slow typing.

- Saved identities: username, key file, agent and password, inherited through folders. Passwords
  use the OS store, or a passphrase-encrypted file in portable mode, and are answered once.

- Jump hosts through PuTTY's SSH proxy, with each hop's legacy settings, port forwards (local, remote,
  dynamic) and ssh-agent login, tested against the Docker server. Changed host keys block. New hosts can be trusted
  automatically by a global setting; a changed key still asks.

- Machines with no GPU paint with the processor directly. Forced with `LINECON_RENDERER=cpu`.

- Palette: typing puts the highlight on the first match, the mouse moves the highlight, a click outside closes it, an empty result says so, and long session names and folder paths are cut with an ellipsis and shown in full on hover.
- Imports from ~/.ssh/config, PuTTY and KiTTY (registry, .reg, portable files) and SecureCRT, by palette
  or by dropping files on the window. SecureCRT passwords go to the secret store, and other tools' stored passwords are not imported. Snippets with folder scope.
  A SecureCRT XML export nested more than 128 levels deep is refused, names and settings longer than 512 bytes are cut, a folder path is held to 512 bytes, and a long ssh config imports in linear time.
  A file dropped on the window is refused over 32 MB unread, as File > Import does.

- The legacy toggle now reaches SSH-1-only devices by itself. Auto-reconnect retries real drops only.

- Serial port discovery and console presets. The device list says what each adapter is (maker and model on Linux, the Device Manager name on Windows), and the field says when no adapter is found or the saved one is not plugged in. A serial port that will not open (missing, no access, in use) says so in plain words and offers the other ports. Algorithm order chosen by the user is what PuTTY negotiates.

- SFTP file browser on request (Ctrl+Shift+S): list, download, upload by drop, mkdir, rename, delete.
- File browser: New folder and Rename take the keyboard when opened (Rename selects the name up to the extension); Enter confirms, Esc cancels.

- MCP server: off by default, loopback with a token, per-pane read or control that is never saved.

- Snippet sharing by exported file.

- First real run on macOS: the window opens, and key login worked, probably through the agent. Fixes from that are in
  `specs/011-first-real-use`.

- Session export and import in a documented format, with folders and optional logins.

- Tested against a real IOS XE 17.18.2 router. RSA with SHA-2 connects by default; SHA-1 ssh-rsa needs legacy.

- Checked with no flags against real IOS XE 17.18.2, Arista cEOS 4.36 and vJunos 26.2, in the CLI and through the
  window's code path. See `tests/lab/README.md`.

- The real window is driven with real input against real devices by `tests/gui`. 21 flows pass on Linux, on both
  drawing paths. On Windows and macOS, CI presses real keys in the real window and checks the bytes a device gets
  (`tests/desktop`).

- Optional highlighting of link states and addresses in device output, per session.

- Updates from GitHub releases: opt-in checks, an Ed25519-signed manifest, a built-in key, and rollback. Tested against
  a local host. The key is in place from v0.0.1-alpha.18. A real update with restart, alpha.28 to alpha.29, worked on
  Windows; Linux has had one without the window (alpha.30 to alpha.31, real release and file swap); the same release is refused with a wrong key or a wrong checksum, and nothing is installed; macOS has not yet. A release with a wrong-key signature or a tampered archive is refused
  in tests, the running program is kept, and the reason is shown, including on the startup check.
- macOS releases are signed and notarized from v0.0.1-alpha.15. Fetching the ticket failed on one CI machine in two
  runs, cause unknown, and rerunning the job on a fresh machine passed.
- The New session dialog scrolls in a short window, so Save and Cancel stay on screen.
- A paste containing Ctrl+Z or Ctrl+O now asks for confirmation, like one with a line ending.
- Dragging to select text starts at the point where the button went down, so a word pressed at its first letter is copied whole.
- A font size or keepalive interval read from a file is held to the range the settings window offers (font 8 to 40, keepalive 0 to 3600 seconds), so an out-of-range value no longer crashes the window or stops keepalives.

## In progress
- Fixes from real use on macOS.

## Next
- Whatever real use of the window turns up.

## Blocked
- Windows signing: the SignPath Foundation declined for now, wanting more public visibility. See #5.

## Known gaps
- On Windows, CI drives the host-key card, the password prompt, a refused connection, drag select, double-click and clearing a selection with real input (`tests/desktop/windows_dialogs.py`). On macOS the same checks run, plus the multi-line paste warning (`tests/desktop/mac_dialogs.py`, against a throwaway local account and sshd). The update offer is not automated on either. Drag anchors about 6 px late (#92).
- OpenSSH private keys are converted once for PuTTY, kept beside the settings. Keys PuTTY cannot import, such as hardware-backed
  ones, still need an agent.
- PuTTY does not read ~/.ssh/config. Use the import command.
- Windows and macOS do not run the Docker legacy test, because hosted runners lack a Linux
  container runtime. They run the loopback tests, and the protocol code is shared.
- On Windows, Ctrl+V with an empty clipboard sends nothing: egui-winit drops the key.
- The system clipboard on macOS awaits confirmation on a build that has the clipboard fix.
- OS secret stores are only automatically tested on Windows. Keychain is confirmed by hand on a real Mac: a saved
  login appears under the service `linecon0` in the login keychain. secret-service needs a logged-in desktop session.
- Pageant and the 1Password agent are untested.
- Importers are tested against samples written from the formats, not exports from real installs.
- MCP is tested with its own client code and has not been run against a real MCP client.
- Saved passwords are not used through a jump host, because the prompt may be the jump host's. The prompt card says so (#338).
