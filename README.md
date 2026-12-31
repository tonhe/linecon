# linecon0

`line con 0`

[![CI](https://github.com/tonhe/linecon/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/tonhe/linecon/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/tonhe/linecon?include_prereleases&sort=date&label=release)](https://github.com/tonhe/linecon/releases)
[![Downloads](https://img.shields.io/github/downloads/tonhe/linecon/total)](https://github.com/tonhe/linecon/releases)
[![License: MIT](https://img.shields.io/github/license/tonhe/linecon)](LICENSE)
[![Platforms](https://img.shields.io/badge/platforms-macOS%20%7C%20Linux%20%7C%20Windows-blue)](#install)
[![Built with Rust](https://img.shields.io/badge/built%20with-Rust-orange?logo=rust)](https://www.rust-lang.org)
[![Protocol engine: PuTTY](https://img.shields.io/badge/protocol%20engine-PuTTY-informational)](https://www.chiark.greenend.org.uk/~sgtatham/putty/)
[![GitHub stars](https://img.shields.io/github/stars/tonhe/linecon?style=flat)](https://github.com/tonhe/linecon/stargazers)

A portable SSH, Telnet (plain or over TLS) and serial client for network engineers. It uses PuTTY
as its protocol engine, so it can still talk to old hardware that needs SSH-1,
group1-sha1, 3des-cbc, arcfour, ssh-dss or SHA-1 ssh-rsa.

Each platform gets a single executable with no installer, bundled runtime or
WebView: macOS (arm64, x64), Linux (x64, arm64) and Windows (x64). Windows also
gets a second, console build of the same program for use in shells.

![Terminal and session sidebar](docs/screenshots/main.png)

The default view is a terminal and a collapsible session sidebar. Everything else
appears when you ask for it.

Settings open in a sheet over the window, so the terminal keeps its size. Folders carry
settings and children inherit them, and each value says where it comes from:

![Session settings in a sheet over the terminal](docs/screenshots/sheet-session.png)

When a device and your settings cannot agree, you see exactly what it offered against
what was allowed, and can allow legacy algorithms with one click:

![Negotiation failure report](docs/screenshots/failure.png)

A file browser opens on request, on the same connection settings:

![SFTP file browser](docs/screenshots/files.png)

The row a right-click menu, the Rename form or the Delete question is about stays highlighted, and the forms open below the list so the list never moves.

A folder's right-click menu starts with Open (the same as a double click) and has Download, which fetches the folder and everything in it into a folder of the same name in Downloads, with a count such as "3 of 12". Links and special files are skipped, folders nested more than 16 deep stop the download, and a name from the server that is not a plain file name is refused before anything is written. A folder that already exists locally is never replaced: the new one gets a number, like "backups (1)". Two names in one remote folder that differ only by case, such as "Notes.txt" and "notes.txt", are numbered the same way, so one never overwrites the other.

Early development; see [docs/STATUS.md](docs/STATUS.md).

## Install

Downloads are on the [releases page](https://github.com/tonhe/linecon/releases).

- **macOS**: unzip `linecon0-macos-*.app.zip` (`arm64` for Apple silicon, `x64` for Intel) and drag `linecon0.app` to
  Applications. Releases from v0.0.1-alpha.15 are signed and notarized. `linecon-macos-*-cli.tar.gz` is the same program
  as a bare executable for terminal use, with no app icon.
- **Linux**: unpack `linecon-linux-*.tar.gz` and run `./linecon`.
- **Windows**: run `linecon-windows-x64.exe`. SmartScreen may warn, since it is unsigned. See the
  [code signing policy](docs/code-signing-policy.md). It is a window program, so Explorer and the Start menu open it
  with no console window. For the command line, put `linecon-windows-x64-cli.exe` next to it: that one is a console
  program, so a shell waits for it and shows its output. Renamed, the pair is `linecon.exe` and `linecon-cli.exe`.

### Updates

From v0.0.1-alpha.18, linecon0 asks once whether to check GitHub for new releases at startup, and the palette can check at
any time. Global settings (Preferences on macOS) turns the startup check on or off. Nothing installs unless you choose it,
and an update must pass a signature check first.

### Code signing

Windows releases are unsigned for now, so SmartScreen warns. See the
[code signing policy](docs/code-signing-policy.md), which also covers privacy: the program has no telemetry and
connects only where you tell it to, plus GitHub if you agree to update checks.

## Use

Run `linecon` with no arguments for the window, or with arguments for a command-line
client (`linecon --help` lists them). On Windows the command line is `linecon-cli`. A file named `linecon.portable` next to the binary
keeps config, known hosts and logs in a `linecon-data` folder beside it. A copy installed with winget
does not use it, because an upgrade replaces the program's folder: its files are in your user folder, and
`winget upgrade tonhe.linecon0` updates it.

Sessions can be browsed in the sidebar or in the session manager window. The View menu has "Sessions in Sidebar" and "Sessions in Separate Window" (the one in use is marked), and the palette
can switch too. The session manager removes the sidebar altogether, and the sidebar items in the View menu are greyed out then. Items that need a session (Reconnect, Send Break, Split and so on) are greyed out until one is open, and File Browser until the session is SSH.
The on or off items (Sidebar, Log Session, and the pair of Sessions in ... choices) show a check mark in a gutter to the left of the label while they are on. Every item in the menu leaves the gutter, so the labels line up.
On macOS the menu bar greys out and marks the same items, and follows each change as it happens.
Hovering a session shows where it connects, such as `admin@10.0.0.1` or `/dev/ttyUSB0 9600`, and the manager window prints that in the row.

| Shortcut (Cmd on macOS) | |
|---|---|
| Ctrl+Shift+T | New tab, with a session picker |
| Ctrl+Shift+Alt+T (Cmd+Shift+T on macOS) | Reopen the last closed tab, with its splits (the last ten are kept while linecon runs) |
| Ctrl+Shift+K | Search sessions, or type `user@host` to connect |
| Ctrl+Shift+O | Session manager |
| Ctrl+Shift+P | Command palette |
| Ctrl+Shift+B | Hide or show the sidebar |
| Ctrl+Shift+L | Move the keyboard to the session list, on the open session's row. The list is one Tab stop: the arrow keys move inside it, the menu key or Shift+F10 opens the row's menu, and Shift+Tab reaches quick connect |
| Ctrl+Shift+I | Settings for this session |
| Ctrl+Shift+S | File browser |
| Ctrl+Shift+D / E | Split right / down |
| Ctrl+Shift+W | Close pane |
| Ctrl+Shift+F | Search scrollback (text as typed, any case; `Aa` matches case, `.*` reads a pattern). Every match on screen is marked, the current one stronger. Pressed again with the bar open, it puts the keyboard in the box with its text selected |
| Ctrl+Shift+C / V | Copy / paste (right-click also pastes, and selecting copies) |
| Ctrl+right-click (Cmd on a Mac) | Opens the terminal menu (Copy, Paste, Select All, Search, Clear Scrollback, Clear Screen and Scrollback, Reset Terminal, Split Right, Split Down) when right-click is set to paste |
| Ctrl+Shift+R | Reconnect |
| Ctrl+Tab / Ctrl+Shift+Tab | Next / previous tab (Control on a Mac too) |
| Ctrl+Shift+PageUp / PageDown | Move the tab left / right (or drag the tab) |
| Alt+arrows | Move between panes |

Tabs can have windows of their own. Drag a tab out of its row, or right-click it and pick Move Tab to New Window,
and it opens in a new window with its connection still running. Drag it onto another window's tab row to move it there,
or onto the edge of a pane to split that pane with it. Where window positions are not known, as on Wayland, dragging a
tab out always opens a new window; Move Tab to Window in the tab's menu, the Window menu or the macOS menu bar
moves it to another.

Quitting, closing a tab and closing a pane ask first while a session is connected ("Don't ask again" in the question turns it off, and Global settings, "Ask before closing connected sessions", turns it back on). A session that has already ended closes at once.

Drop sessions from another tool on the window to import them: a SecureCRT XML export or Sessions folder, PuTTY or
KiTTY `.reg` files and portable sessions, or an OpenSSH config. Folders are kept. SecureCRT passwords are decrypted
into your OS secret store, asking for its configuration passphrase if you set one. Other tools' saved passwords are left
behind. A SecureCRT export can also hold your saved credentials and private keys, so treat it like a password file and
delete it afterwards.

Drop an iTerm2 `.itermcolors` or Windows Terminal `.json` scheme on the window to import it.

## Session logs

Every connection is logged by default, to a `logs` folder next to the config. Session → Log Session starts or stops
the log on an open tab, Open Current Log opens it, and Open Log Folder shows them all. A log is always a `.log` or `.txt` file: anything else gets `.log` added. In settings, under Logging, and
per folder or session like any other setting:

- **File name**: `%S` session, `%H` host, `%P` port, `%U` user, `%F` folder, `%Y` `%M` `%D` `%h` `%m` `%s` `%t` the
  date and time. A `/` makes folders, so `%F/%S/%Y-%M-%D` keeps a folder per session and a file per day. The default is
  `%S-%Y%M%D-%h%m%s`, a file per connection.
  If a log cannot start, or stops on a write error, the window says so.
  A name that Windows reserves for a device (COM1, NUL, CON and so on) gets an underscore in front.
- **Add to a log with the same name**, or replace it. A log another open tab is still writing is never replaced, nor are
  the earlier files of one that has moved on to a new file: the new one gets a number after its name. A log whose own
  name comes round again, such as `%h` a day later, replaces its own file. A session that reconnects by itself goes on in
  the log it had, and only Reconnect by hand replaces it.
- **Text or raw**: by default the log holds what the screen showed, without colours, and with a pager's `--More--`
  and anything rubbed out removed. Raw keeps every byte as the device sent it.
- **Start of each line**: a time stamp by default, with the same fields. Clear it for none.
- **On connect** and **On disconnect**: lines of your own, such as `== %S (%H) %Y-%M-%D %h:%m:%s`.
- **New file** each day or each hour, or past a size.

If a log cannot start or stops on a write error, that session's pane shows a bar saying so in plain words, with a Log settings button and a Dismiss button. The bar goes away once logging starts.

A log folder on a slow or dead network drive doesn't hold up the session. linecon keeps up to 16 MB of output for each
session and writes it when the drive answers. Past that, the pane says output isn't being saved, and the log gets a line
with how many bytes are missing. Quitting waits up to 10 seconds for logs that are still being written.

Logs hold whatever the device printed, `show running-config` included, so treat the folder accordingly. Imported
session files never set where logs go.

## Moving sessions

In the sidebar, Ctrl+C (⌘C) on a session or folder copies it, and Ctrl+V (⌘V) on a folder, or on a session in it,
pastes a copy there with all its settings. Right-click offers Copy, Paste and Duplicate too. A new session goes in the
selected folder, or in the folder of the selected session, and its login can be picked or made in the same dialog.
A folder's right-click menu has Connect all, which opens the sessions directly in it, each in its own tab (it asks
first above ten). Deleting a folder says how many sessions and folders go with it, and how many of them are open.
A new folder, or a rename, never leaves two rows with the same name in one place: a new folder is numbered
(New folder 2) and a rename to a name already there is refused with the box left open.

Export everything from the command palette, or one folder by right-clicking it, to a readable file described in
[docs/session-format.md](docs/session-format.md). Drop that file on another window to import it. Folders and
inherited settings come along, usernames and key paths only if you ask, and passwords never.

Only one window can save the settings. A second window shows a notice across the top, can still open saved sessions, and
checks every few seconds (or on "Try again") whether the first has closed. When it takes over, it reads the settings
file again. If it has changes made while it could not save, it waits for "Reload settings" before dropping them.
Until then it can use saved passwords but not save, change or remove them.

If the settings file has a mistake in it, linecon0 says so across the top instead of showing an empty first-run window.
The file name, line and column are shown with the parser's message. The sessions are still in the file, and nothing is
saved until it is fixed. "Open file" and "Show in folder" help with the repair, and "Try again" reads it again.

If the settings cannot be written (a full disk, a read-only folder), a notice across the top says the changes are not
saved, since when, and why, and linecon0 keeps trying every few seconds. "Try now" tries at once and "Show in folder"
opens the folder. The footer of the settings panel gives the same reason, and "Changes saved." appears once it works.

## Agent access

linecon0 can act as an [MCP](https://modelcontextprotocol.io) server so an AI agent can work in sessions you
choose. These are live sessions on real equipment, and output from a device could contain text that tries to
instruct the agent, so everything is opt-in:

- The server is off until you turn on "Allow agent access" in Settings or start it from the command palette. While it is on, the window shows "Agent access on" along the bottom, with a way to turn it off, and a pane only shows its agent label while an agent could really use it. A tab where an agent has access carries a small "agent" mark, and the palette marks the pane's current level.
- When an agent asks to type, the box can be answered with the mouse, with Tab and the buttons, or with Ctrl+Shift+Enter (approve) and Ctrl+Shift+Backspace (deny); on macOS, Cmd+Enter and Cmd+Backspace. Plain Enter never approves, and Esc denies once a button has the keyboard. The box has a "Show pane" button that brings the pane to the front, the pane is outlined while the box is open, and the box says "1 of N waiting" when more than one request is queued.
- "Agent access: show the log" in the palette, and "Show the agent log" next to the switch in Settings, open the folder with the log selected (on Linux, the folder).
- Each pane starts with no access, and you grant it one pane at a time from the palette. No mode is ever saved, and
  agents have no way to change one.
- Read lets an agent see the pane. Ask also lets it propose input, and you approve, edit or deny each proposal with the
  mouse. The box shows the line and byte count, and Approve stays off until the end of a long text has been scrolled into view. Edit text puts the keyboard in the text, at its end once you have read that far and at its start before that. While editing, the count follows the edited text, Send edited follows the same rule, and opening the editor after reading to the end keeps the end in view. When one proposal takes the place of another, Approve stays off for half a second so a click meant for the first cannot approve the second. Proposals expire after five minutes or on disconnect. The text area fills the card width, so its scroll bar stays at the card edge.
- Every agent call, reads and refused calls included, is added to `agent-log.jsonl` in the settings folder, one JSON object per line. Each entry carries the time. Text sent at a password prompt is not kept, and the log starts over at 10 MiB.
  It records what was proposed, sent and decided, and that a screen was read, never what was on it.
  Values after words such as `password`, `secret`, `key-string` and `community` are written as `<redacted>`.
- Full control lets it type without asking. That lasts until the connection drops, including an automatic reconnect,
  and the pane then goes back to asking.
- A pane with access is marked on screen, and input is refused while it is waiting on a password.
- Agents cannot open connections, read saved passwords or change settings.
- Its token file is only readable by you on macOS and Linux. On Windows it relies on your profile folder's permissions,
  and a portable copy on a FAT or exFAT drive has no file permissions at all, so anyone with the drive could use it.

Point your MCP client at the command `linecon mcp`.

## Build

    git clone --recursive https://github.com/tonhe/linecon
    cargo build --release -p linecon

Needs Rust, CMake 3.19 or newer and a C compiler. Tests use Docker for the legacy SSH server where available.

## License

MIT. See [LICENSE](LICENSE). PuTTY is MIT licensed by Simon Tatham and contributors, and JetBrains Mono and Inter are
under the SIL Open Font License. `linecon --licenses` prints every notice the program carries, including its
dependencies'. linecon0 is built from PuTTY's main branch at the commit `linecon --version` shows, not a tagged release.
That commit always includes PuTTY's newest release (0.85 today): releases are where security fixes land first, and a
weekly check opens an issue when a new one is out. PuTTY sits in `vendor/putty` with the small patches listed in
`vendor/patches`, and CI proves it is upstream plus those and nothing else.
