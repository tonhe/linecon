# Decisions

Choices made where the requirements left room, newest last.

## 2026-11-03: Commit identity uses the GitHub noreply address

The repo is public and history is hard to rewrite, so commits use the account's
noreply address instead of a personal email.

## 2026-11-03: Rust, alacritty_terminal and egui

The default stack holds up. egui is immediate mode, which suits a custom terminal
grid widget, draws through a single GL context with no WebView, and has a
headless test harness for screenshot tests. iced would look similar but costs more
to get a custom grid widget through its layout system.

## 2026-11-03: One engine thread owns all of PuTTY

PuTTY keeps global timers, callback queues and socket tables, so it cannot run
one instance per thread. All sessions share a single thread running PuTTY's own
`cli_main_loop`. Other threads post commands and wake it through a pipe (Unix) or
event handle (Windows).

## 2026-11-03: PuTTY is built by its CMake and linked as its plink target is

`build.rs` runs CMake on the vendored copy, building the `plink` target
because it depends on every library the shim needs and proves PuTTY's own link
line works at the pinned commit.

## 2026-11-03: The shim replaces PuTTY's storage.c at link time

The shim defines every function in PuTTY's `storage.h`, so the linker never pulls
the platform `storage.c`. PuTTY therefore never reads the Windows registry or
`~/.putty`, which portable mode requires. Settings arrive as key/value pairs in
PuTTY's saved-session vocabulary, parsed by PuTTY's own `load_open_settings`. That
keeps defaults and validation in PuTTY and makes imported PuTTY sessions trivial.
No random seed file is kept; PuTTY seeds from the OS on each start.

## 2026-11-03: Refusing an algorithm means declining PuTTY's warning

PuTTY appends any class missing from a preference list, so a list cannot exclude
anything. With legacy off, legacy classes sit below the `WARN` marker and the
application declines the resulting prompt. With legacy on, `WARN` goes last. No
coverage is lost, because every class stays reachable by switching the toggle.

PuTTY has no preference setting for MACs: its list is fixed in `ssh/transport2.c`.
FR-004 is narrowed accordingly, and MACs are reported but not configurable, since
exposing them would require patching PuTTY.

## 2026-11-03: Failure reports use a read-only probe connection

PuTTY's "Couldn't agree" message lists only the one class that failed, and a
declined weak algorithm is not reported as a mismatch at all. To show everything
the device offered, a failure triggers a short second TCP connection that reads
the server's version line and plaintext KEXINIT and then hangs up. This is a
display-only decoder, not a second SSH implementation. It cannot run through a jump
host, so those failures fall back to PuTTY's message. Packet logging was rejected
because it would mean writing session traffic to a file.

## 2026-11-03: Legacy test server is OpenSSH 6.7 from Debian jessie

It is the newest packaged server with SSH-1, ssh-dss, arcfour256, group1-sha1 and
SHA-1-only ssh-rsa, so no source build is needed. PuTTY's SSH-2 code has
`arcfour128` and `arcfour256` but not plain `arcfour`, which the test suite uses as
its natural "no common cipher" case.

## 2026-11-03: Linux builds on Ubuntu 22.04

The UI needs glibc to load X11 and Wayland at runtime, so a musl static binary is
not an option. Building on the oldest supported runner gives the widest glibc
compatibility. Windows links the C runtime statically for the same reason.

## 2026-11-03: Settings live in an inspector, commands in a palette

There is no settings dialog or toolbar. A right-hand inspector opens for one node at a time
and shows each value's source; a command palette reaches everything else. Theme files are
imported by dropping them on the window, which avoids a file dialog dependency.

The inspector has since become a settings sheet; see 2026-12-04 below.

## 2026-11-03: Ctrl+C and friends go to the device

egui's window layer turns Ctrl+C, X and V into clipboard events and swallows the key. A
network engineer needs those as control characters, so the view maps them back. Copy and paste
are Ctrl+Shift+C and V, or Cmd on macOS. One known limit: Ctrl+V with an empty clipboard sends
nothing, because egui emits no event for it.

## 2026-11-03: Encrypted secret file uses Argon2id and ChaCha20-Poly1305

Standard RustCrypto implementations rather than anything from PuTTY, which has no API for this.
The header is authenticated, its cost parameters are capped so a tampered file cannot demand
absurd memory, and a wrong passphrase looks the same as tampering. These only protect local files.

## 2026-11-03: macOS ships as a zipped .app as well as a bare executable

A bare Mach-O file is awkward on a Mac: Finder cannot treat it as an app, and it loses its
executable bit inside an Actions artifact zip. The .app is still one download, and the program is
the same single binary, so constraint 2 holds. Linux and macOS archives preserve the executable bit.
The bundle is ad-hoc signed only. Notarization needs a paid Apple Developer account, so Gatekeeper
still blocks a downloaded copy until the user allows it. In portable mode the marker and data sit
beside the .app, because writing inside a signed bundle would break it.

## 2026-11-03: Windows secrets use Credential Manager

The brief says DPAPI. Credential Manager encrypts with DPAPI and is the supported interface to it,
and the same library covers Keychain and secret-service. On Linux it talks D-Bus in pure Rust,
because linking libdbus would add a runtime dependency to the portable binary.

## 2026-11-03: Saved passwords answer once and skip jump hosts

A wrong saved password could otherwise lock an account by retrying, so the second prompt goes to the
user. With a jump host configured the prompt may belong to the jump host, and answering would send
the target's password to the wrong machine, so saved passwords stay out of that path for now.

## 2026-11-03: The jump host's settings are served as a PuTTY saved session

PuTTY's SSH proxy builds its Conf by loading a saved session named after the proxy host, and otherwise
uses defaults, which would drop legacy algorithms on the hop. The shim's storage layer answers that
lookup with settings the application supplies, prefixed `Jump.`. PuTTY stays unpatched. `ProxyLocalhost`
is always set, so a target that looks local cannot skip the jump. A mistyped jump host fails the
connection rather than going direct.

## 2026-11-03: The Rust toolchain is pinned

Floating stable meant CI could run a newer clippy than a developer's machine and fail on code that
looked clean. `rust-toolchain.toml` and the workflow name the same version, bumped deliberately.

## 2026-11-03: SFTP file requests are encoded in Rust, over PuTTY's SSH

PuTTY's sftp.c waits for replies by pumping the event loop inside its receive call, so running it on the
shared engine thread would freeze every other session. A helper process would avoid that at the cost of a
second copy of the engine per transfer. Instead PuTTY opens the `sftp` subsystem and carries everything
SSH, and a small codec handles SFTP v3 requests. That is a file protocol above SSH, so constraint 1 holds.

## 2026-11-03: Agent access is opt-in at every level

The brief lists an MCP server so an agent can drive open sessions. These are live sessions on network gear, and
text from a device can try to instruct an agent, so the server is off by default, grants are per pane and never
saved, and the tools for opening connections or reading secrets do not exist. The window re-checks access when it
applies queued input, so withdrawing a grant wins over anything in flight.

## 2026-11-03: Quick connections are kept once they work

Connections from the quick connect box go in a "Quick sessions" folder, but only after they connect, so
typos do not pile up. Reconnecting reuses the entry and moves it to the top, and only the newest 25 are kept
there. Dragging one to another folder keeps it for good. Passwords are saved only by asking.

## 2026-11-03: Session bundles are versioned TOML, without passwords

No agreed standard exists for terminal client sessions, so linecon0 defines a small documented format using
the same types as its config file. Export files get shared, so passwords are never included, not even encrypted.
A folder export folds in what it inherited, and an import never touches existing entries.

## 2026-11-03: RSA with SHA-2 is modern, and SHA-1 ssh-rsa is legacy

PuTTY has one preference class for rsa-sha2-512, rsa-sha2-256 and ssh-rsa, so a list cannot separate them, and
treating the class as legacy refused current gear such as IOS XE, which has only an RSA key signing with SHA-2.
The class stays below the warning line, and the warning PuTTY raises names the exact algorithm it chose, so the
application accepts it for rsa-sha2-* and declines it for ssh-rsa. PuTTY stays unpatched. A consequence is that
modern keys are still preferred over RSA, as before.

## 2026-11-03: We send our own SSH version string

PuTTY's placeholder for unofficial builds, `-Unidentified-Local-Build`, appears in device logs. The shim defines
the version strings itself, as `linecon_<version>`, so `utils/version.c` is never linked.

## 2026-11-03: A saved password belongs to one session unless shared on purpose

Quick connections reused any login with the same username, which would have sent one device's saved password to
another. Usernames like admin say nothing about passwords. Automatically saved sessions now only share a login
holding no password, and remembering a password never changes a login that other sessions use. Sharing is still
possible by choosing the same login in settings.

## 2026-11-03: Signing runs only for tags, and half-configured signing fails

The signing secrets reach only the packaging step of tag builds, in a throwaway keychain. Having some secrets but
not others stops the release rather than silently shipping unsigned. With none set, builds stay ad-hoc.

## 2026-11-03: Two renderers, and startup failures are shown

Cloud desktops and many VMs have no GPU, and Windows offers them no usable OpenGL, so a window that needs OpenGL
just fails to appear. Both OpenGL and wgpu are built in. Windows starts with wgpu, which has a software Direct3D
adapter, and everything else starts with OpenGL. Each falls back to the other, at the cost of a larger binary.
With no console on Windows, startup failures also go to a message box and to `linecon-error.log` beside the config.

## 2026-11-03: The Windows build is a console program that hides its console

As a GUI-subsystem program, a shell does not wait for it, so an interactive `linecon ssh` competed with cmd for
the keyboard and output landed after the prompt. A single executable cannot be both, so it is a console program,
and it releases its console when started from Explorer. The cost is a console window that may flash on a double
click. Attached to a shell, the window's errors stay visible.

## 2026-11-04: Updates are opt-in and signed with their own key

The program asks once at first launch, because it runs on client networks where an unexpected call out needs a reason.
A SHA-256 file on the same release page proves nothing if the release is tampered with, so CI signs a manifest with an
Ed25519 key held only in a repository secret, and the public key is built in. That key can sign anything, so anyone
who can change the release workflow could use it: the protection is against a tampered release or download, not a
compromised repository. macOS installs only notarized updates and otherwise links to the download page.

## 2026-11-04: SecureCRT passwords are imported, decrypted

Imports used to leave every saved password behind. SecureCRT users moving sessions would otherwise retype all of them,
and the encryption is only as strong as the configuration passphrase, usually empty. They are decrypted once and go
only to the secret store, never to the config file or a bundle. An inline password gets its own login so it cannot be
sent to another device, and a SecureCRT credential stays shared because its owner chose that. The older `Password`
format is not read, so those sessions ask.

## 2026-11-04: A panic ends the program, except that a pump says so first

Most locks unwrap, and a panic inside a C callback aborts. Carrying on with state that may be half-changed is worse for a
tool connected to live devices. A pane's pump thread marks its pane closed as it goes, so a panic there cannot leave a
pane looking connected.

## 2026-11-05: New host keys can be trusted automatically, changed ones never

Trust and remember is the default answer for a host seen for the first time, and a global setting, off by default, takes
that answer without asking and prints the fingerprint in the terminal. Anything that contradicts what is remembered, a
different key or a new key type on a known host, still asks, and there Enter means Cancel. Telling these apart asks the
key store rather than reading PuTTY's wording, since a change of wording must not turn a warning into a silent accept.

## 2026-11-05: The menus are the list of shortcuts

The window's key handling reads the same entries the menus show, so a shortcut cannot exist without its menu item. On
macOS the menu takes the keys, and a key it takes never reaches the window, so each runs once. Copy and paste are the
exception: text fields only respond to the keys themselves, so the menu names those shortcuts in the label and leaves
the keys alone.

## 2026-11-05: New sessions go in the selected folder, or the top level

A selected session says nothing about where a new one belongs, and following it put sessions inside collapsed folders
where nobody could find them. Only a selected folder decides, the dialog shows and can change the choice, and the
result is revealed. There is no special default folder: the top level is that, and clicking empty space returns to it.
A new session is a dialog with a Save button and nothing exists until then. Editing an existing one still saves as you
go, shortly after each change, and the panel says so.

## 2026-11-05: With no GPU the program paints its own window

Cloud desktops and jump boxes are where this tool gets used, and they have no GPU. Windows offers them Direct3D emulated
in software, and on a four core machine that took every core to reach 8 frames a second. Building a frame took under a
millisecond, so no tuning of the program could help. Those machines now use a small rasterizer and a plain window
surface, which reached 30 frames a second on the same machine at a few percent of one core. The ready-made backend for
this tracks an older egui, and what egui draws is simple enough to own. On this path the session manager is a panel in
the main window, and there is no screen reader support yet.

## 2026-11-05: PuTTY is vendored, not a submodule

A release failed because PuTTY's git server dropped the connection while CI fetched the submodule. PuTTY now sits in
`vendor/putty` as upstream published it, with the commit in `vendor/PUTTY_COMMIT`, so building needs nothing but this
repository. It is not patched (changed on 2026-12-29, below): `packaging/putty.sh check` compares git's hash of the
directory with upstream's tree for that commit, in a workflow of its own so that a release never waits for that server,
and `packaging/putty.sh update <commit>` is the only way it changes. A separate mirror repository was considered and
not wanted.

## 2026-11-06: With no GPU, the session manager stays a panel

Screen readers now work on the no-GPU window: it connects egui's accessibility tree the same way eframe does. The
session manager there is still a panel inside the main window, not a window of its own. A second window would mean the
runner managing several windows, surfaces and damage buffers, for a machine where every pixel is already painted by the
processor. The panel does everything the window does, and nothing about it depends on being separate.

## 2026-11-06: Window state lives beside the config

Window size and place, the selected row, the sidebar and which saved sessions were open are kept in `window.ron`,
`window-cpu.json` and `window-state.json` next to `config.toml`, not in it. They describe one machine's window, and the
config may be copied or synced between machines. Sessions that were open are offered on the empty window, and never
reconnect on their own: a device should not see a login nobody asked for.

## 2026-12-04: The folder chooser is the system's own

Browse beside the log folder uses `rfd` with its portal backend on Linux (no GTK) and the native chooser on Windows and
macOS. A chooser that looks like the rest of the desktop is worth one small dependency (MIT), and the same one can serve
the SSH key file field later. Logging stays on by default; this only shows where the logs go.

## 2026-12-04: Settings open in a sheet, not a docked panel

The right-hand inspector took width from the terminal, so opening it resized the terminal and the device redrew its
screen for a window nobody had changed. Settings now open in one sheet centred over the window, for a session, a
folder or the global settings. The terminal keeps its size and keeps drawing underneath. The sheet opens only when
asked for (a row's Settings, the menu or the palette), has one flat list of sections, saves as you type, and
closes with Esc, Done, the close button or a click outside. The docked panel is gone, not kept as an option.

Principle IV rules out default docked panels and sprawling settings dialogs. One sheet that is never open by default,
with a flat section list and no dialogs nested to move between pages, is read as within it: the default view is still
the terminal and the sidebar, and every setting is one level deep. Each value still shows where it comes from, as
principle V asks.

## 2026-12-05: Two Windows programs, one for windows and one for shells

Windows decides at start whether a program gets a console, from one field in the executable. A console program
started from Explorer or the Start menu gets a console window, which flashed up before linecon0's window. The
manifest setting that stops it works only on Windows 11 24H2 and later. A window program never gets one, but a shell
does not wait for it and shows none of its output. No single executable can be both.

So Windows gets two, built from the same code. `linecon.exe` is the window program and keeps the release name
`linecon-windows-x64.exe`, which older versions update from. `linecon-cli.exe` (`linecon-windows-x64-cli.exe`) is the
console program for shells and scripts. The update replaces both when both sit together, and checks each against the
signed manifest before changing either. Given arguments with its output going to a file or a pipe, the window program
still runs the command, so scripts and older versions' update check keep working; at a shell prompt it says to use
`linecon-cli.exe`. A small launcher that starts the window program and hands the console over was the other choice,
and was not wanted: two real programs are simpler to build and to reason about.


## 2026-12-05: eframe is patched so every window has an accessibility tree

eframe 0.37 starts AccessKit only for the main window. The Session Manager, settings and other windows of their own
had no accessibility tree, so a screen reader saw an empty window. linecon now builds eframe from a copy of exactly
the released 0.37.0 in `vendor/eframe`, through `[patch.crates-io]` in the workspace `Cargo.toml`. The only change
is the one proposed upstream in egui pull request 8810 ("Give child viewports an AccessKit adapter in eframe"): a
window other than the main one starts hidden, gets its AccessKit adapter, and is shown after its first frame is
painted. AccessKit refuses to attach to a window that is already showing, so the order matters.

Drop the patch, the `[patch.crates-io]` entry and `vendor/eframe` when linecon moves to an eframe release that
includes that change and the one from 2026-12-30 below. Showing the Session Manager inside the main window was the other choice, and was not taken:
it keeps a separate window where the platform can open one.

## 2026-12-06: Ctrl+Shift+Minus is Smaller Text off macOS

Bigger Text, Smaller Text and Reset Text Size use the app modifier with +, - and 0 (Ctrl+Shift off macOS, Command on
macOS), so Ctrl+Shift+Minus no longer reaches the device on Windows and Linux. The device still gets 0x1F (Ctrl+_,
undo in emacs) from Ctrl+/ and from Ctrl+Minus, as xterm sends it. The text size changes for one window for this run
and is never saved.

## 2026-12-09: System notification for a watched word

A watched word can also show a desktop notification, through notify-rust (the pure Rust backend on Linux, the system
notification centre on macOS and Windows). It is a separate setting from the tab flag, off by default, and only works
while the tab flag is on. The text names the session and never the device's output. One notification per session
every 10 seconds. If the system has no notification service, the failure is printed once and nothing else changes.

## 2026-12-29: PuTTY carries listed patches, starting with one

This replaces "never patched". `vendor/putty` is now upstream at the commit in `vendor/PUTTY_COMMIT` plus the patches in
`vendor/patches`, applied in name order. `packaging/putty.sh check` applies them to upstream's tree and compares git's
hash of the result with the directory, so any change that is not in a listed patch still fails. `packaging/putty.sh
update <commit>` applies them to the new commit, and stops before replacing anything if one no longer fits.

The first patch gives each Montgomery multiplication its own scratch space. PuTTY keeps one per curve, which is right
for a program with one thread, but it means only one thread at a time can work on a curve. linecon wants to convert keys
away from the thread the sessions share. The cost is up to a tenth more time on a small curve's multiplication, about
0.1 ms a login. Keep patches few and small: each one has to be carried through every PuTTY update.

## 2026-12-29: Linux talks to the Secret Service without the keyring crate

keyring 3 needs zbus 4 on Linux, which has a published advisory and no fixed release. Linux now uses the
secret-service crate directly, still pure Rust. macOS and Windows keep keyring 3, so nothing changes there.

Saved passwords keep the collection, attributes and content type that keyring gave them, so v0.0.1-alpha.40 and
later versions read each other's. `tests/secret-service/run.sh` checks that against GNOME Keyring in a container.

## 2026-12-29: A remote forward's name is looked up off the engine thread

PuTTY looks up a remote forward's destination on the thread that runs every session, so a slow name server stopped
them all. This change adds no patch to the vendored sources. `shim/forward_lookup.cmake`, which PuTTY's own CMake project includes,
renames the lookup and connect calls in `ssh/portfwd.c`, the lookup in `proxy/proxy.c` and, on Windows, the error text
call in `windows/network.c`. The shim answers with a socket that keeps what is written until the name is known.
PuTTY still decides whether a proxy looks the name up instead.

`build.rs` checks the built objects and fails if a call was not renamed, so a PuTTY update cannot quietly bring the
stall back. This needs CMake 3.19 or newer. The server decides how many connections a forward opens, so all sessions
share 4 lookup threads and a queue of 64, and a connection beyond that is refused.

PuTTY has to accept the connection before the name is known. When the lookup fails, the server now sees the
connection open and then close, where it used to be refused.

## 2026-12-29: Key files are read off the engine thread

PuTTY reads a login's key file and certificate on the thread that runs every session, so a file on a share that had
stopped answering stopped them all. This change adds no patch to the vendored sources. `shim/forward_lookup.cmake`
renames the calls that make and load them in `ssh/ssh.c`, `ssh/userauth2-client.c` and `ssh/login1.c`, and `build.rs`
checks the built objects as it does for the lookups. The shim holds the login layer back until the files are in
memory, and PuTTY then parses them from there. What it says about a bad file is the same as before.

Nothing can interrupt a read of a dead share, so a login gives up on a file after 30 seconds and goes on as if it could
not be opened. At most 16 threads read key files: at most 4 of them the same file, and at most 8 of them files in the
same folder. So one dead file or folder does not use them all up, though a dead share can if logins use keys from
several of its folders. PuTTY's own size limit for a key file still holds. A file is read again for every connection,
since it may have changed, and is wiped when the login ends. A read that comes back after that is wiped on arrival.

The window gets a key ready on a thread of its own too, before it connects. That has the same limit, and the login
then tries the file again, so a tab whose key never arrives takes about 60 seconds to go on without it.

## 2026-12-29: The SSH agent is asked without holding up the engine thread

PuTTY connects to the SSH agent, and on Windows can wait for Pageant's whole answer, on the thread that runs every
session. An agent that was busy or hung stopped them all. The same CMake file now renames the agent calls in
`ssh/login1.c`, `ssh/userauth2-client.c` and `ssh/agentf.c`, so logins and agent forwarding ask through
`shim/agent_query.c`. This change adds no patch to the vendored sources, and `build.rs` checks the renames.

On Linux and macOS the agent's socket no longer blocks. On Windows each request has a thread, because sending a window
message to Pageant cannot be cut short. At most 16 run at once and the rest wait, oldest first.

An agent gets 20 seconds to take a request. It then has 60 seconds to list its keys and 120 for anything else, since a
signature may wait for somebody to touch a token or approve it. After that the login goes on to its next method, and
the event log says why. On Windows the 20 seconds cover only the wait for one of the 16 threads. Handing the request
over then counts towards the 60 or 120, because the thread cannot say when Pageant has taken it.

linecon has no setting for agent forwarding yet, and PuTTY's default is off, but the engine side is ready for one. On
Linux and macOS PuTTY joins a forwarded channel straight to the agent's socket, which never waits. That stays, because
some agents tie a key to one connection. On Windows the same step waits for as long as Pageant's pipe is busy, so
`agent_connect` is renamed there in `ssh/connection1-client.c` and `ssh/connection2-client.c`, and each request is sent
on its own instead. Requests sent that way, which on Linux and macOS happens only when the agent's socket does not take
the connection, share a limit of 32 for all sessions. One beyond that, or one too short to be a request, is answered
with a failure.

## 2026-12-30: A second eframe patch, for saving the window's place

eframe saves the window's place on a thread of its own, but each save waited on the UI thread for the one before it,
and closing waited with no limit. A settings folder on a network drive that stopped answering froze every window.
The copy in `vendor/eframe` now skips a save while the last one is still running and writes the newest place at the
next autosave. Closing waits two seconds at most. If the drive is still stuck by then, the last place is lost and the
window opens where it was saved before, or at the default place if the save was cut off part way.

Turning off eframe's own saving and writing the place from linecon was the other choice. It would mean copying
eframe's code for reading and restoring the place too.

## 2026-12-30: The Wayland clipboard libraries are patched so a paste can't wait for ever

On Wayland a paste reads from the program that owns the clipboard. smithay-clipboard 0.7.3 (text) and arboard 3.7.0
(pictures) wait until that program answers, on the thread that draws every window, so one hung program froze all of
linecon. linecon now builds both from copies of the released crates in `vendor/smithay-clipboard` and `vendor/arboard`,
through `[patch.crates-io]`. The only change is a limit of 4 seconds, which arboard already has on X11. A paste that
reaches it pastes nothing, and an answer that comes later is thrown away.

No released version of either crate has a limit. Reading the clipboard on another thread inside linecon was the other
choice. egui-winit reads it before linecon sees the key, so that would have meant a patched egui-winit instead. Drop
each copy and its `[patch.crates-io]` entry when linecon moves to a release that has a limit.

## 2026-12-30: eframe says that resizable windows can go full screen on macOS

A crash report from an Intel Mac says the title bar's list of views changed while AppKit was drawing it (#699). For a
window that does not say whether it can go full screen, AppKit decides by itself each time it is asked, and it asks
during that draw. A trace showed the window's stored answer change in the middle of a draw. From AppKit's code, that
change adds or removes the full screen button, which is in the list being drawn.

So `allow_full_screen` in `vendor/eframe/src/native/macos.rs` sets `NSWindowCollectionBehavior::FullScreenPrimary` on
every resizable window when it is created. With OpenGL the main window is made on a path of its own, together with the
display, so the call is made there as well as where the other windows are made. AppKit's code skips its own guess for a
window that has this value. While a sheet is attached to the window it can still change its answer. That value is the one
that allows full screen, so the button stays.

The crash was reproduced in four CI runs on an Intel Mac without this setting, and one of them recorded the button change
and the crash together. Later runs of 300 rounds of minimize and restore, with and without the setting, did not crash, so
a clean run does not prove the fix and the report stays open.

The smoke test reads the setting back from the real main window and fails if it is missing.

winit creates the window and eframe shows it, so the change sits in the eframe copy that linecon already builds from
(2026-12-05). Patching winit as well was the other choice. Dropping the eframe copy later means making this change
somewhere else first.

## 2026-12-30: Noticing every connection the server closes

PuTTY's SSH code could miss the end of a connection, and the session went on looking connected (#878). The SSH-2
reader waits for the packets that came before the end, and nothing woke it once they had been dealt with. The reader
that takes over after the server's version line was never told about an end that had already arrived.

`shim/lost_end.c` wakes the one and tells the other, through three calls renamed in `ssh/ssh.c` by
`shim/forward_lookup.cmake`. Patching the vendored sources was the other choice, and isn't needed.

## 2026-12-30: Which SSH connections are opened again by themselves

Auto-reconnect used to skip every SSH session that ended with an exit status, so that typing `exit` stayed closed.
PuTTY also gives a status to a connection that was lost, so no SSH session ever came back by itself (#1095).

The engine now says whether a connection was dropped. It was if the far end or the network closed it and none of these
happened first: the remote command ended, the server closed the session (some do without a status), the server sent an
SSH disconnect message, a login was tried and not yet accepted, or a host key or weak algorithm question was still
open. A login cut off half way is never sent again by itself, because the server may have counted it as a failure and
repeating it can lock the account.

PuTTY tells the shim about an end by the far side directly. The start of a login, the end of the remote command and a
disconnect message come from PuTTY's own event log and error text, which are fixed English in the vendored sources.

## 2026-12-31: A second PuTTY patch, for a serial port that goes away

PuTTY's serial code for Linux and macOS (`unix/serial.c`) ended the whole program when a read or write on its port
failed. That is right for one session per program, but here it took every other session with it. A closed port also
stayed in PuTTY's list of open ones with its memory freed, so closing one serial session could stop another from
receiving. `vendor/patches/0002-serial-port-gone.patch` makes a lost port close only its own session and say why, as
PuTTY's Windows code does, and takes a port off the list before closing it.

The shim does its part by treating a serial session that has an exit code as closed, because PuTTY's serial code always
says it is connected. It can't do the rest. The list and the function that closes a port are private to that file.
Renaming its calls to `exit`, as the shim does with other calls, isn't enough either: the code after them expects never
to run, and would go on with a failed write as if it had sent something.

This was worked out on Linux with simulated ports, which the tests use too. It has not been tried with a real adapter or
by hand on a Mac.

## 2026-12-31: Three of PuTTY's own fixes, ahead of its next release

Patches 0003 to 0005 are PuTTY's own commits e209a0e, 42d3140 and d664c6d, unchanged. They make it check the Ed25519,
Ed448, RSA and DSA host keys and the Diffie-Hellman group a server sends, and end the connection with an error when one
can't be right. They are on PuTTY's main branch and in no release yet. A group must be odd and from 1024 to 8192 bits,
which is the range PuTTY asks the server for. Drop each one when `vendor/putty` moves to a commit that has it.
