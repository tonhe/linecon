# Status

## Done
- Importing or exporting a file on a network drive that has stopped answering no longer freezes the window (#864). Each import, export and drop has its own thread, so one stuck file doesn't hold up the others. Two exports to the same file are written in the order they were asked for. Quitting waits for an export that is still being written, and after half a second a dialog names the file and offers Cancel and Quit anyway. If the export fails, linecon stays open and says so. If you change folder in the file browser before the drive has answered for a dropped file, the file isn't uploaded and linecon asks you to drop it again.
- A menu that doesn't fit below its title gets shorter and scrolls. It used to move up over the menu row, so a second click on Session chose Reconnect and dropped the live session. The list of all tabs does the same.
- A window that cannot save its settings, because another window has them open or the settings file could not be read, now leaves saved passwords and key passphrases as they are and says so. Reading the settings again also unties open tabs from saved sessions that do not go to the same place.
- The search bar says "10000+" when there are more matches than it counts, and a bar that is opened again no longer shows the old count (#966, #967).
- Telnet and telnet-over-TLS sessions can sign in by themselves (#708). Turn on "Sign in automatically" in the session's Connection settings and linecon sends the saved login's user name when a prompt like `login:` or `Username:` ends a line, then its saved password when `Password:` does. The prompt texts are editable, one per line, and the wait for each prompt is 10 seconds by default. The password goes out once per connection and only after its prompt was seen: a repeated prompt after a failed login, a prompt that never comes, or the user typing first leaves the sign-in to the user. When the device asks again after the password went out, linecon takes it as refused and an automatic reconnect does not try again. Off by default; the password comes from the same saved-password store as SSH.
- Two windows on the same encrypted passwords file no longer drop each other's saved passwords: each save, and a change of passphrase, re-reads the file under a lock and applies only its own change. If the file was given a new passphrase meanwhile, the save is refused and says so (#660).
- The Edit menu now reads Copy, Paste, Select All, Find… (the old View > Search Scrollback, same shortcut), then the clear items. Select All is also a menu item and not only in the right-click menu (#136).

- Global settings has a gear button beside "+" in the sidebar (tooltip with the shortcut), and is no longer in the "+" menu, which now opens beside the button so it does not cover the quick connect field. Choosing an entry closes the menu, with the keyboard as well as the mouse. The File menu item is named Global settings… like the button, palette and panel; macOS keeps Settings… (#139).

- Faint text (the shortcut beside a menu item, a field's hint, small notes) reaches 4.5 to 1 on panels, menus and fields in every bundled theme, and still looks fainter than a label. A theme whose faint text already reads that well keeps it.
- Keyword highlighting reaches 4.5 to 1 against the terminal background on every bundled theme: a colour that is too faint is darkened (light themes) or lightened (dark themes), keeping its hue. The device's own colours are untouched (#142).
- In light themes our own text colours reach 4.5 to 1 on buttons and on the selected row, and the scrollback thumb and the current search match stand out from the terminal. The themes' own terminal colours are unchanged. (#812)
- In dark themes muted text reaches 4.5 to 1 on buttons and on the selected row, and the scrollback thumb stands out from the terminal (3 to 1, or 4.5 while scrolled back). (#816)
- The Snippets tab says what a snippet is and how to run one when it is empty, and how commands are sent once there are some. Entries are separated, Delete is a quiet × on the name row with an Undo for a few seconds, and New puts the keyboard in the new snippet's name with its text selected (#143, #144).
- Snippet boxes keep the keyboard when the "Deleted" line with Undo goes away, and Ctrl+Z after a delete or Undo no longer brings in another snippet's text.

- The sidebar right-click menu shows F2 on Rename and Del on Delete, says "Copy session" / "Copy folder" and "Paste session" / "Paste here", puts an ellipsis on the two export items, and reads "Session Settings" or "Folder Settings" like the View menu (#137).
- With a folder and a row inside it both marked, the delete question names the folder and counts what is in it.
- Dropping a dragged row below or above a long sidebar list no longer moves it into a folder that is scrolled out of view.
- The session manager's list scrolls to the row the keyboard moves to, and to a new or pasted session. The sidebar used to take the request and leave the manager where it was.
- Bigger Text, Smaller Text and Reset Text Size in the View menu and the command palette change the terminal text size of the window for this run: Command with +, - and 0 on macOS, Ctrl+Shift with +, - and 0 elsewhere, and Command or Ctrl with the mouse wheel over a pane. The saved size is not changed (#207).

- Serial: data bits is a row of choices (5 to 8) like parity, and a new Stop bits row offers 1, 1.5 and 2 (default 1). It inherits from folders and global settings. Old session files load as before (#140, #141).
- The terminal text stops before the scrollbar strip, so the last column can be clicked and selected once a pane has scrollback.
- A pane with scrollback has a scrollbar at its right edge: drag the thumb, click the track to move a page, and a "Jump to bottom" button appears while scrolled back.
- Two split panes that ask at once (a password each) keep separate password fields, so both can be answered.
- A long name in the sidebar ends with "…" before the "···" button and the protocol tag, and hovering the row shows the whole name (#180).
- A question or failure card in a narrow split pane is centred on the window, in front of every pane, instead of hanging over the sidebar and being clipped by the pane beside it (#212).
- Enter in the palette or connection finder is no longer lost when it comes in the same moment as the last typed characters, as with fast typing or a paste followed by Enter. It acts on the list for the full text.
- The mouse wheel scrolls the list in the command palette and Find or Connect. The list follows the highlight only when the arrow keys or typing move it.
- In a narrow window with a tab open, the sidebar steps aside so the terminal keeps at least 60 columns, and comes back when the window widens. The › button still shows it on request, and hiding it by hand is remembered (#189).
- The palette, the settings sheet's section list and the algorithm failure card fit a small window: the palette narrows and keeps its list inside the window, the section list scrolls instead of running into the footer, and the failure card's buttons wrap (#181, #197, #182).
- A checkbox with a long name wraps it in a narrow settings sheet instead of being cut off (#915).
- The algorithm failure card takes the keyboard from its dead terminal, on Close: Tab reaches "Allow for this session and retry", and Esc closes (#995).
- Tab and Shift+Tab scroll the settings and the new session form to the control they land on. The wheel and mouse clicks do not move them (#827).
- Shift+click in a terminal extends the selection from the last click, or from where a drag started, to the clicked cell; a second Shift+click moves the end.
- Double-click selects a whole MAC or IPv6 address: a colon no longer ends a word. A word such as `Password:` is selected without its one trailing colon.
- Ctrl+click (Cmd+click on macOS) on an http or https address in the terminal output opens it in the browser. While the key is held, the address under the pointer is underlined and the pointer becomes a hand. A plain click still selects text. An address wrapped across two rows is not joined.
- Windows ships two programs: `linecon.exe` is a window program, so Explorer and the Start menu open it with no console window on any Windows version, and `linecon-cli.exe` is the console program for shells. An update replaces both when both are installed (#462).
- A copy installed with winget is left to winget to update: the notice shows `winget upgrade tonhe.linecon0`. It ignores `linecon.portable` and keeps its files in the user folder, saying so once if it finds a marker or a `linecon-data` folder beside it, and it will not start if there is no user folder. An install to a custom location is not recognised.
- A release also carries both Windows programs in one zip, for package managers (#6). The bare files stay, and updates use those.
- "Lock saved passwords" in the command palette forgets the opened passwords again, for the encrypted file; connected sessions stay connected.
- The unlock-saved-passwords prompt says why it appeared and what Skip does, labels its field, keeps Unlock greyed while the field is empty, and reports a wrong passphrase in plain words. Serial sessions, and Telnet or Raw sessions with no jump host, no longer ask for it.
- Saving a typed password while saved passwords are locked no longer connects before the unlock prompt is answered. The session opens after it, with the password if you unlocked, and the password is no longer lost when the login also has a saved key passphrase.
- The passphrase prompt works from the keyboard: Tab and Shift+Tab go round its fields, buttons and the "Forgot the passphrase?" link, and Enter on a button does only what it says (#825).
- Tab and Shift+Tab move between the close or quit prompt's box and buttons, and an Enter or Space held down since before a dialog asked its question does not answer it (#826).
- Choosing the passphrase for the first saved password asks for it twice, with "Set passphrase" greyed until the two match, and says what Skip does (#115).
- A letter, a 0 typed on its own, or a digit that would pass 65535 is not taken by the Port box, which keeps the number and the cursor where they were. Deleting always works: what is left stays as typed, leading zeros included, until the keyboard leaves the box (#945).
- An empty Port field reads "22 (default)", or the port of the chosen protocol, so it is clear the default is in use (#116).
- Opening a session from the sidebar, a menu or the editor puts the keyboard in its terminal; a prompt that comes first keeps it until it closes.
- While a menu is open (a right click, the tab list, the sidebar's "+"), the keys stay out of the session. Esc closes the menu and the terminal has the keyboard again.
- "Add login" in New session puts the keyboard in the new login's Username field, as it does in the settings.
- In the session list the telnet, serial or raw tag keeps clear of the "···" settings button, so it can be read on the hovered and selected row.
- PuTTY shim and engine: SSH, Telnet, serial and raw through one event API.
- Telnet over TLS, part 1: a `telnets` protocol value (default port 992), the `telnets://` quick-connect form and a `known_certs` file path.
- Telnet over TLS, part 2: a Telnet over TLS session connects through a local relay in front of PuTTY's Telnet. The first time a server's certificate is seen, a card shows its fingerprints and asks whether to trust it; a certificate that has changed, expired, or does not match the name gets a warning card that defaults to Cancel. Trusted certificates are remembered in `known_certs`. It is offered in the session editor, and it cannot be combined with a jump host. The `linecon` command line does not open it yet; use a saved session or `telnets://host` in quick connect.
- Telnet over TLS, part 3: a connected Telnet over TLS tab shows a small "encrypted" tag, with "Encrypted (TLS)" on hover and in its accessible name. It appears only after the certificate was accepted and the connection is running; a tab that is still connecting, waiting on a certificate answer or ended makes no claim, and never shows "not encrypted".
- CI builds and tests macOS arm64/x64, Linux x64/arm64 and Windows x64.
- Releases are listed at https://github.com/tonhe/linecon/releases, newest first.
- Legacy test on both Linux runners against a Docker OpenSSH 6.7: group1-sha1, 3des-cbc,
  arcfour256, hmac-md5, ssh-dss, SHA-1 ssh-rsa, 1024-bit host keys and SSH-1.
- Negotiation failures report offered versus allowed.
- Session logs: on by default, as text without escape codes or as raw bytes, with a file name template, line
  stamps, connect and disconnect lines, daily, hourly or size rotation, and Log Session on an open tab. The Log
  folder field shows the real folder, has Browse and Open buttons, and says when the folder will not work.
  A folder picked after the settings close is stored too (#907).
  A name with no date or time in it gets a new number at each rotation, and the earlier files are kept.
  Logs are written on their own thread, so a log drive that stops answering holds up neither the session nor the
  window. Up to 16 MB per session is kept until the drive answers. Past that, output is left out of the log, and
  the tab and the log both say how much is missing. Quitting waits up to 10 seconds for logs to finish.
- Session tree with inheritance and provenance, config persistence, portable mode. Rows copy, paste and duplicate
  (Ctrl+C / Ctrl+V or right-click). New sessions go beside the selected one and can pick or make their login. A serial session saved there keeps none, even if one was picked before Serial was.
  Deleting a login that sessions use, or that has a saved password, asks first and says how many are affected.
- Terminal window: sidebar, tabs (drag or Ctrl+Shift+PageUp/PageDown to reorder), splits, palette, settings sheet, cards, themes and import, session
  logs, broadcast, search, auto-reconnect. Quit, close tab and close pane ask while a session is connected. Tested headlessly only.
  With more tabs than fit, the row scrolls (mouse wheel), the open tab stays in view, "+" stays at the right, and the
  all-tabs button lists every tab.
- A tab behind the front one that has printed since it was last shown says "new output" on the tab and in the all tabs list. It clears when the tab is shown.
- Move a tab to a new window: right-click the tab, the Window menu, the palette, or drag the tab out of its
  window. The tab keeps its connection and splits. Needs the GPU window. Tested headlessly only.
  The sidebar opens sessions in the main window; the palette, quick connect, the session manager
  and the macOS menu bar act on the window in front. Sessions open in any window are offered
  again next start, all in the main window.
  The palette, quick connect box, paste question, unlock box and other overlays open in that window too.
- Move a tab into another open window: right-click the tab, the Window menu or the palette, and
  pick the window by name. An extra window left with no tabs closes; the main window stays open.
  The window given the tab comes to the front, the main window included.
  A tab can also be dragged onto another window's tab row, or anywhere over that window to go
  at the end of its row. Where the system does not say where windows are, as on Wayland, a
  dragged tab always opens a new window.
  Dropped near the edge of a pane, in its own window or another, a tab's panes split that pane
  on that side instead, and the tab closes. The half it will take is shaded while hovering.
  The macOS menu bar's Window menu has Move Tab to Window too, with one item for each other
  window, kept current as windows open and close. CI checks it in the real macOS menu bar.
  It also has Minimize (Cmd+M), Zoom, Bring All to Front and the list of open windows, View ends
  with Enter Full Screen (Ctrl+Cmd+F, or Fn+F on newer macOS), and the app menu's Cmd+, item is called Settings…, as on
  current Macs (#162, #164). The palette finds Global settings as "settings" or "preferences".
  Panes not on screen in the window in front (windows behind it, tabs behind others) redraw
  their output about 20 times a second at most, so busy windows in the back do not slow typing.

- Quitting, closing the window or restarting for an update while the settings cannot be saved asks first: try again, save a copy to a path you type, or quit anyway. While it is open, typing, pasting and shortcuts do not reach the session behind it. Until then a failed save is tried again every five seconds, also while the window is idle or minimized.

- Saved identities: username, key file, agent and password, inherited through folders. Passwords
  use the OS store, or a passphrase-encrypted file in portable mode, and are answered once. A forgotten passphrase can be given up: "Forgot the passphrase?" in the
  unlock prompt, after a confirmation, moves the file aside (kept) and clears the saved-password marks.
  Change passphrase… (palette, and the menu by Global settings, or Settings on macOS) gives that file a new passphrase,
  in the same format, so older versions still open it.
- A login's key passphrase can be saved the same way: tick "Remember this passphrase" in the key prompt, and it is
  saved once the session connects. It is not offered through a jump host or for a quick connect. If a saved one stops
  opening the key, the prompt comes back with a note and the box ticked, and the new one replaces it. "Forget
  passphrase" on the login form removes it, as do changing the login's key file and deleting the login (#313).
  Saving or forgetting a password or key passphrase from the keyboard keeps the keyboard in that part of the form.
  Forget pressed while saved passwords are locked asks for the passphrase and then removes the password or key
  passphrase. A key passphrase that no login uses any more is removed the next time saved passwords are unlocked.
- The window keeps drawing, and other sessions carry on, while the keychain or the encrypted passwords file is slow to
  answer. Passwords are saved and removed in the background, in the order asked for (#852).
  Until a password typed on the login form is stored, the form says "Saving in" and the place it is saved. Forget works
  during the wait too (#904).
- Quitting, and restarting after an update, wait until the settings and saved passwords are stored. The window keeps
  drawing meanwhile. After half a second a dialog says what linecon0 is waiting for and offers Cancel and Quit anyway.
  Once linecon0 is stopping, it gives the disk and the password store about 10 seconds. Try again and Save a copy in
  the "could not be saved" question run in the background too (#871).

- Jump hosts through PuTTY's SSH proxy, with each hop's legacy settings, port forwards (local, remote,
  dynamic) and ssh-agent login, tested against the Docker server. Changed host keys block. New hosts can be trusted
  automatically by a global setting; a changed key still asks.

- Machines with no GPU paint with the processor directly. Forced with `LINECON_RENDERER=cpu`. In that window a quick double-click still selects a word when a frame is slow to draw. On macOS the same is true of the ordinary window, torn-off windows included (#776).

- Palette: typing puts the highlight on the first match, the mouse moves the highlight, a click outside closes it, an empty result says so, and long session names and folder paths are cut with an ellipsis and shown in full on hover.
- Imports from ~/.ssh/config, PuTTY and KiTTY (registry, .reg, portable files) and SecureCRT, by palette
  or by dropping files on the window. SecureCRT passwords go to the secret store, and other tools' stored passwords are not imported. Snippets with folder scope.
  A SecureCRT XML export nested more than 128 levels deep is refused, names and settings longer than 512 bytes are cut, a folder path is held to 512 bytes, and a long ssh config imports in linear time.
- The SecureCRT passphrase prompt names the import file, reads correctly for one password, does nothing until a passphrase is typed, stays open with "Checking N passwords" while it works, clears its wrong-passphrase message when the field changes, and takes Esc only when it has the keyboard. A skipped prompt comes back with "Decrypt imported passwords" in the palette (#251 to #256).
- Esc cancels a host key, certificate or password question only when the keyboard is on it or on its pane. Esc in the pane beside it, the find bar or another field leaves it open. With a menu or a dialog open over the window, Esc closes that and leaves the question.
  A file dropped on the window is refused over 32 MB unread, as File > Import does.
  Importing a file again asks before adding sessions that are already there (same name, address and user): Skip existing is the default, Import as copies puts them in a numbered folder, and nothing is changed or deleted. A linecon0 session export asks the same way (#1012).

- The legacy toggle now reaches SSH-1-only devices by itself. Auto-reconnect retries real drops only: the network or the server went away. It doesn't after `exit`, a server that says goodbye (some do for an idle timeout or an admin's kick), a login the server hasn't accepted, or a host key question (#1095).
- While a session counts down to reconnect, "Stop retrying" on the card ends the countdown and leaves the tab and its scrollback open. Reconnect turns retrying back on for that tab.
- Enter in a disconnected pane, or one that failed to connect, does what its Reconnect or Try again button does, and the pane says so. A connected session gets Enter as before. A disconnected pane that is broadcasting to connected ones leaves Enter to them (#770).
- Broadcast leaves out a session that is still connecting, so typing, pastes and snippets are not held and run on it after login. Snippets also leave out a session at a password or host key question. A paste with a line delay stops for a session that reconnects partway.
- A disconnected session is no longer counted or named in a broadcast paste. A paste made into a disconnected pane says so: it names how many other panes get it, or that it goes nowhere. A snippet run in a disconnected pane says it was not sent to it. (#818)
- Closing a split pane, or moving it to its own tab, gives the keyboard to the pane that takes its space, not to the first pane in the tab. (#912)
- The word "broadcast" is no longer painted over the bottom of a pane, where it covered the prompt. In a split it is on each broadcasting pane's strip; the tab and the Broadcasting button say it as before.
- In a narrow window the broadcast button says "Broadcast N" and tab titles cut further, so the open tab's close button is not hidden under it. (#911)
- The command palette leaves out a snippet that has no command yet, which would have sent a bare Enter.
- After "Stop retrying" the card says auto reconnect stopped for the tab, and its buttons wrap onto a second row in a narrow pane (#267, #268).
- While the window is minimized or covered, sessions still reconnect, agent input still reaches its pane, changes are still saved and update checks still finish (#601).
- Closing a minimized or covered window, from the taskbar for example, asks about connected sessions and unsaved settings like the window's own close button. The window opens again to show the question, or the dialog about a save that is taking long. (#1040)
- On macOS the menu bar works while the window is minimized. Quit quits, and any other command opens the window and runs there. (#1041)
- Moving, resizing or closing a window keeps working when the drive with the settings folder stops answering. linecon saves the window's place in the background, and closing waits two seconds for it at most (#885).
- Edit has "Reset Terminal" (also in the palette and the terminal menu, Cmd+Option+R on a Mac, Ctrl+Shift+Alt+R elsewhere). It puts character sets, modes, colours, the cursor and tab stops back to the start and clears the screen, keeps the scrollback and sends nothing to the device (#702).
- Telnet and raw sessions show a small "not encrypted" tag on their tab (and in the pane header of a split). Hovering it says everything on the session, passwords too, crosses the network in clear. It takes no terminal rows and changes no behaviour. SSH and serial show nothing new (#701).
- Edit has "Clear Scrollback" and "Clear Screen and Scrollback" (also in the palette), with no shortcut. They empty the pane locally, send nothing to the device and leave the log alone (#246).

- Serial port discovery and console presets. The device list says what each adapter is (maker and model on Linux, the Device Manager name on Windows), and the field says when no adapter is found or the saved one is not plugged in. A serial port that will not open (missing, no access, in use) says so in plain words and offers the other ports. Algorithm order chosen by the user is what PuTTY negotiates.
- In a small window or pane, the card for a serial port that would not open scrolls its text and keeps its buttons in view.
- When a serial port goes away, its session says it is disconnected and why, and can be reconnected. The other sessions carry on. Closing one serial session no longer stops another from receiving. Tried on Linux with simulated ports, not yet with a real adapter or by hand on a Mac.
- Serial ports are looked up away from the window, which used to stop every few seconds for it while a serial session's settings were open. The settings say "Looking for serial adapters…" until the first answer.

- SFTP file browser on request (Ctrl+Shift+S): list, Open and Download on folders (whole folder, links skipped), download, upload by drop, mkdir, rename, delete. Closing it during a transfer asks first. Long file names are cut in the middle before the size column; hover shows the full name.
- Command line: `linecon ssh` also takes `user@host`, `host:port` (`[2001:db8::1]:2222` for IPv6) and `-p <port>`, and `telnet` takes `host:port` and `-p`. An option linecon does not know stops the command with `unknown option ...` (and the nearest real one) and exit code 2, instead of being ignored.
- Command line: a wrong command now prints one line saying what was wrong (for example `ssh needs a user`, `99999 is not a port (1 to 65535)`, `unknown command shh`) and a pointer to `linecon --help`, with exit code 2, instead of the whole usage text. `linecon help` prints the usage on stdout like `-h` and `--help`, and the usage lists all three.

- File browser: New folder and Rename take the keyboard when opened (Rename selects the name up to the extension); Enter confirms, Esc cancels.
- File browser: the path is a box. Type or paste a path and press Enter to go there (a missing folder shows the error under it), or select and copy it (#227).
- File browser: its login prompt now shows the same title and server text as the terminal's login card, with the host it is signing in to (#222).
- File browser: a long host key question scrolls inside the panel and the buttons stay in view in a small window (#223).
- Marked rows in the session list are moved, copied and connected in the order the list shows them, not the order they were clicked.
- Sidebar from the keyboard: the session list is one Tab stop, landing on the selected row, and the arrows move inside it. Focus Sidebar puts the keyboard on the open session's row (quick connect when there are no sessions). The menu key or Shift+F10 opens a row's menu with the keyboard on its first item, and Esc gives the keyboard back to the row. Tab meets + before the hide button, as they read (#145, #146, #148, #149).
- The keyboard stays in the session list after a rename, a new folder's name, a move, or a delete asked for with Del or the row's menu. It's on the row that was changed, or on the next one after a delete. It used to go to the open session, so the next arrow or Del key was sent to the device.
- Tab no longer stops on the empty space under the session list (#829).
- In the session list a second Shift+click moves the far end of the selection, which is still taken from the row first clicked.
- File browser from the keyboard: Focus File Browser (Ctrl+Shift+G, or Cmd+G) opens it and moves the keyboard into the list. Up, Down, Home and End move a visible selection, Enter opens a folder or downloads a file, Backspace goes up, F2 renames, Delete asks to delete, the menu key or Shift+F10 opens the row's menu, Esc returns to the terminal (#219).
- File browser: the delete question names the file or folder and the device, says it cannot be undone, and says up front that only an empty folder can be deleted (#220).
- File browser: folders end in a slash, the list has Name, Size and Modified headings (Modified when the panel is wide), the toolbar has Upload and Download, and the close button matches the others (#127).
- File browser: in a narrow window it stays beside the terminal: its buttons wrap, and in a short window it scrolls as one, with a question or form at the top (#853).
- File browser: its questions start on the harmless answer and Esc keeps, the list has the keyboard again after a question or form, and nothing typed at one reaches the device (#855).
- File browser: a new line, a tab or another control character in a file name shows as a mark (`\n`, `\t`), so the list and the questions keep the name on one line. The file keeps its real name.
- File browser: a cancelled or failed upload removes the half-sent file. If it was replacing a file, that one is kept and the panel says it is incomplete, until dismissed or uploaded whole, through a lost connection and Try again.
- File browser: if the connection has dropped, or the device stops answering, the next action says the connection was lost and offers Try again.
- File browser: losing the connection, or pressing Try again, keeps the keyboard in the panel, so what is typed there does not reach the device.
- File browser: a clicked file takes the keyboard, so Enter and Delete act on it and are not sent to the device. The list ignores keys while a row's menu is open, and Enter starts nothing under a Replace question (#898).
- File browser: in a small window the panel narrows (below its usual minimum if it must) so the terminal keeps at least 200 points of width (#224).
- File browser: one form at a time. New folder, Rename, Delete and Replace close each other, and a Delete or Replace question blocks the others until answered, and a file dropped meanwhile gets a notice (#221).
- File browser: the row menu has "Download to..." (a folder chooser that starts where the last one was, for this run). A connection that fails shows a "Try again" button, and a device without SFTP says so in plain words (#216, #217).
- File browser: while it waits for the device it shows a spinner and what it is doing ("Loading…", "Uploading…", "Deleting…"), and Up, Refresh and New folder are disabled until the answer arrives.
- File browser: "Cancel transfer" shows "Cancelling…" as soon as it is clicked, since a slow link takes a while to finish the block in flight.
- File browser: a key file that takes long to read is named while the browser waits for it ("Getting the key file <name> ready…").
- File browser: the transfer progress bar no longer draws its spinning arc over its own text.
- File browser: dropping a folder on it says "Folders can't be uploaded yet. Drop the files inside it." instead of treating it as sessions to import (#229).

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
  (`tests/desktop`). Started from Explorer, no console window shows; CI checks it by starting the program the way
  Explorer does and watching every window shown (`tests/desktop/windows_launch.py`). CI also reads every menu item
  and its shortcut, checks which items grey out, moves tabs between windows from the Window menu, and answers the
  close and quit questions (`tests/desktop/mac_menus.py`, `tests/desktop/windows_menus.py`).
- On macOS, Quit linecon0 in the app menu and Cmd+Q ask first while a session is connected, as File > Quit does elsewhere.
  The stock item used to quit at once.

- Optional highlighting of link states and addresses in device output, per session.
- "Customize…" under that setting lists the words it colours, grouped as good, warning and bad, with a box for each, separate boxes for IP and MAC addresses, a field to add your own word or phrase in a group, a sample line that shows the result, and "Reset to defaults". The choices are saved only when changed, so older versions are unaffected until then (#277).
- The word list keeps the keyboard: after Enter or "Add word" it is in the field for the next word, after removing a word it is on the next one, and after "Reset to defaults" it is in the field (#1061).

- Updates from GitHub releases: opt-in checks, an Ed25519-signed manifest, a built-in key, and rollback. Tested against
  a local host. The key is in place from v0.0.1-alpha.18. A real update with restart, alpha.28 to alpha.29, worked on
  Windows; Linux has had one without the window (alpha.30 to alpha.31, real release and file swap); the same release is refused with a wrong key or a wrong checksum, and nothing is installed; macOS has not yet. A release with a wrong-key signature or a tampered archive is refused
  in tests, the running program is kept, and the reason is shown, including on the startup check.
- Once there is a stable release, a later alpha is published as a GitHub prerelease and does not take "Latest", so
  stable builds are not offered it; alphas still update to it. A stable release is always Latest.
- CI updates a real built program on Linux, Windows and macOS: an old test build checks, downloads, verifies,
  swaps itself (and on Windows both programs) and restarts as the new one, served from the CI machine with a key made
  for the run. A wrong key, a changed download and a new program that will not start are refused there too, and the
  old program is left as it was (`tests/update/`, #7). On Windows and macOS the same check also clicks the update strip in the
  real window: Update then Restart now, Skip this version, and Later (#25). The macOS check runs the plain test binary; the swap of the signed .app bundle stays a hand check.
- macOS releases are signed and notarized from v0.0.1-alpha.15. Fetching the ticket failed on one CI machine in two
  runs, cause unknown, and rerunning the job on a fresh machine passed.
- The New session dialog scrolls in a short window, so Save and Cancel stay on screen.
- A paste containing Ctrl+Z or Ctrl+O now asks for confirmation, like one with a line ending.
- A new setting, "Flag a tab when one of my words shows up out of sight", marks the tab and asks for your attention (a taskbar flash or dock bounce, not a pop-up) when one of the words you added to the highlight list appears in a session that is not in front. It is off by default and only watches the words you added, not the built-in list (#706).
- A second setting, "Also show a system notification for it", shows a desktop notification when one of your added words appears in a session that is out of sight. It needs the tab flag on, is off by default, names the session and never shows what the device printed, and sends at most one per session every 10 seconds. A system with no notification service stays quiet and the tab mark still shows (#706).
- A new setting, "Pause between pasted lines", sends a confirmed multi-line paste one line at a time with that many milliseconds between lines (0, the default, sends it all at once). A "Pasting: line 2 of 9" box with a Stop button shows the progress. A device that tells the program a paste is coming (bracketed paste) still gets it in one piece (#704).
- The paste question says "1 line" for one line, and says why it asks: the line ends with Enter, or the text holds Ctrl+Z or Ctrl+O, which the preview shows as ^Z or ^O. The preview numbers each line, keeps a long line on one row (it scrolls sideways) and uses the normal text colour (#201, #202).
- On Wayland, a paste gives up after 4 seconds when the program that owns the clipboard has hung, and pastes nothing. It used to freeze every window until that program answered or was closed. (#943)
- Dragging to select text starts at the point where the button went down, so a word pressed at its first letter is copied whole.
- The serial baud rate can be typed (any whole number above zero, Enter to apply) as well as picked from the list, which now also has 300, 460800 and 921600. The box is named Baud rate for screen readers (#301, #302). The session file field is unchanged.
- The Console preset box in a serial session's settings shows the preset that matches the current baud rate, data bits, parity, stop bits and flow control (or Custom), and highlights it in the open list. It used to read "Choose a cable type" even after a pick (#300). The baud box is tied to its label (#301).
- A dropdown list is as wide as its box. An entry that does not fit is cut with "..." in the middle (so the end of a folder path stays readable) and shows its full text on hover, in the New session Folder and Login lists and in the settings Login list (#303).
- A font size or keepalive interval read from a file is held to the range the settings window offers (font 8 to 40, keepalive 0 to 3600 seconds), so an out-of-range value no longer crashes the window or stops keepalives.
- The terminal font can be chosen in global settings, Terminal, from the fixed-width fonts installed on the computer (#310). The bundled JetBrains Mono stays the default, and the session file only gets a terminal_font entry once another font is chosen. A chosen font that is no longer installed falls back to the bundled one, and the settings say so.
- The built-in terminal font is now JetBrainsMono Nerd Font Mono, so prompt symbols (powerline arrows, file, git and weather icons) draw instead of boxes (#553). Widths and line height match the old font. Icon set licences and the CC BY credit are in `assets/fonts/NerdFonts-NOTICE.txt` and the notices.
- Session and global settings open as a sheet over the window instead of a side panel, so the terminal keeps its size. Esc, Done or a click outside closes it and gives the keyboard back to the terminal, or to the sidebar row when no tab is open. Keys typed in the sheet no longer reach the device.
- Sidebar rows can be put in order: drag a row between two others (a line shows where it lands), drop on a folder's middle to move into it, "Sort by name" in a folder's or the top level's menu, and Alt+Up/Down move the focused row among its neighbours. A drag shows a ghost with the name (or "3 sessions"), dims the row, outlines the targets and shows a not-allowed cursor where nothing takes it; Esc cancels. The list scrolls when a row is dragged near its edge, and a "Move to top level" strip and menu item reach the top level (#241, #242, #243).
- The file browser's notice after a transfer reads "Saved name (25.0 MB) to Downloads" instead of a full path and raw bytes, shows the full path on hover, and has "Show in folder" and "Dismiss" buttons (#215).
- The settings sheet lists its sections down the left side: Connection, Terminal, Logging and SSH, plus Serial for serial sessions, Snippets for folders and global settings, and Logins for global settings. Only the settings scroll, and the sheet reopens on the section you last used.
- A session's settings show SSH only for SSH sessions, and a serial session no longer shows a Login picker it would never use. Reconnect automatically moved from SSH to Connection, since it works for Telnet, Raw and serial sessions too. Saved settings are unchanged.
- The settings sheet's header says what you are editing: a session's protocol, address and folder, how many sessions a folder holds, or that global settings apply to every session that does not set its own. A folder's Connection section has a Name field that renames it, and global settings no longer tag every row "default".
- The settings sheet takes the keyboard when it opens. The section list is one Tab stop and Up and Down change section, Tab stays inside the sheet, and a screen reader hears it as a dialog named after what it edits, with a list of sections.
- A number typed into a setting (font size, scrollback, keepalive and the rest) is applied when you leave the box, so typing 16 no longer passes through size 8 on the way. An emptied box goes back to the number it had. Up and Down step the number by one.
- A question over the settings sheet (delete a login, forget a host key, an unsaved password) gives the keyboard back when it closes: to the control that had it, or to the section list when that control is gone. Esc with an unsaved password typed asks about it.
- Two checks for accessibility (#10): the session tree works with no pointer at all (Tab reaches it, the arrows walk it, Left and Right close and open folders, Enter connects), and at 200% zoom in a 1100 by 700 window the main window, the settings sheet and the session manager keep every control inside the window and none over another. A person with a screen reader still has to try it.
- The Logging settings show an example file name under the pattern ("Example: core-sw1-20260302-140509.log") and list the tokens one per row (#121).
- The SSH settings explain the Port forwards box (L, R and D, with an example) and what Legacy algorithms allows (#122).
- Screen readers can read the Session Manager window. Before, only the main window had an accessibility tree, so the Session Manager was an empty window to them (#532).
- The Session Manager closes from the keyboard: Esc (the first Esc empties Search if it has text), Ctrl+W (Cmd+W on macOS), or Ctrl+Shift+O again, and the keyboard goes back to the terminal. The app's other shortcuts work while it is in front. Down from an empty Search moves into the session tree, Up from the top row goes back, and the arrow keys now work in the tree (#150, #151).
- The Session Manager labels its two boxes: "Search" and "Connect to", the latter with a Connect button (#124).
- A search result in the Session Manager highlights across the whole row, and clicking anywhere on the row opens it. The folder and address are close to the name's size (#768).
- A password or host key question that arrives while the settings sheet is open now shows over the sheet and can be answered there, and the sheet stays open. So does the question before deleting a login. Session settings does nothing while the sheet or the New session dialog is already open.
- Splitting a pane the same way again shares the row or column equally: three splits right give four panes of 25%.
- Pane dividers move from the keyboard (Alt+Shift+Left/Right/Up/Down, or the Session menu), a double-click on a divider evens out its row or column, and Session, Make Panes Equal evens every split in the tab.
- Zoom Pane (Ctrl+Shift+Z, Cmd+Z on macOS) fills the tab with the focused pane and marks the tab; the same key, a split, or moving to another pane puts the rest back. Focus Pane Left/Right/Up/Down (Ctrl+Shift+Alt+arrows, Cmd+Option+arrows on macOS) moves to the neighbouring pane.
- Each pane of a split names its session in a slim strip along its top; the pane with the keyboard has its name and a 2 px border in the accent colour, and a click on a strip moves the keyboard there. A pane alone in its tab has no strip (#123). The name has the whole strip, so a narrow pane still says which device it is (#913). A stacked pane keeps its strip and a line of terminal however far a divider is pushed (#914).
- A settings file that cannot be read shows a plain notice across the top with the file, line and column, and Open file, Show in folder and Try again. The file is never overwritten while it is unreadable.
- `linecon --open <name>` starts the window on a saved session; `--open ssh://user@host:port` on a host that is not saved. An unknown name opens the window and says so.
- Quick connect says why it did not connect (bad port, raw needs a port, unknown scheme) and keeps the text. Hovering the box lists the forms it takes. The welcome text wraps in a narrow window (#328, #329, #330).
- Drop-down lists (Theme, Login, Console preset, Folder) stay attached to their box in a small window, open above when there is no room below, never cover the menu bar, and end on a whole row with a visible scroll bar when they scroll (#298, #315).
- Drop-down lists work from the keyboard: Down, Enter or Space opens one on its current entry, Up, Down, Home and End move, typing jumps to the entry that starts with it, Enter or Space picks and Esc closes without changing it. Enter in an open list picks rather than saving the dialog (#297).
- The menu bar on Windows and Linux works from the keyboard: F10, or Alt pressed and released on its own, moves the keyboard to File. Left and Right move between menus, also when the mouse opened one, Down or Enter opens one on its first item, and Esc or picking an item gives the keyboard back to where it was. Alt with another key still goes to the device, and so do Shift+F10 and Alt+F10 (#147). A menu opened from the keyboard stays open when the pointer happens to rest on another title.
- The Enter or Space that picks a menu item does only that. It no longer also presses the control that gets the keyboard back (#1059).
- When the menu titles do not fit across the window (the smallest window at 200% zoom), the menu bar wraps onto a second row, so every menu stays reachable. With room it is one row as before. On macOS the menus are native and nothing changes (#691).
- A menu or right-click menu taller than the window scrolls, and follows the keyboard (#927).
- Settings has "Send F10 to the device instead of opening the menu bar" (Windows and Linux, off by default) for device programs that use F10, such as htop and mc. With it on, F10 in the terminal goes to the device and an Alt tap still opens the menu bar (#617).
- Password and passphrase fields have a Show button, so a typo can be checked before Enter. The key passphrase prompt names the key file and the session in plain words, and a wrong passphrase shows as an error under the field (#311, #312, #314).
- Global settings, SSH, lists the remembered host keys with each one's host, port, type and SHA256 fingerprint, with a search box, where the file is and Show in folder (#248). Forget removes one after a confirmation, and a session's SSH settings can forget the key for its own host. A forgotten host always asks on the next connection, even with "Always trust and remember new host keys" on, and Enter does not trust it. When the known hosts file is there but cannot be read, that setting is ignored for the run and every host key is asked about, since a changed key would look new.
- The host key question fits a small window: the fingerprint comes first, the text scrolls, and the three buttons wrap instead of running off the card.
- The host key question names the session and host ("New host key for core-sw1 (10.20.0.2)"), shows the key type and fingerprint on their own lines with a Copy fingerprint button, and keeps the engine's full text under Details for a new host. A changed key still shows its warning in full (#117). Key types are named as `ssh-keygen -l` names them, with the size on ECDSA (RSA, ECDSA 256, ED25519), here and in the remembered keys list, whose search finds a key by host or type.
- In a small window or pane the host key, certificate and older-algorithm cards scroll their text and keep the buttons in view, and Tab from a card's last button goes back to its first.
- Prompts ignore a key that was already held down when they appeared.
- In the smallest window, settings and the login editor stay inside the settings dialog: the section list narrows, names wrap with their source underneath, and rows of choices carry on to the next line. A long session name no longer pushes the host key or certificate answers off the window.
- When a device only offers older algorithms, the card says so in plain words and lists the ones it wants, with the full lists behind Details. The button reads "Allow for this session and retry" and says underneath whether that turns on Legacy algorithms in the saved session or applies to this connection only (#118).
- The login prompt card stays inside the window: a long banner scrolls, many fields scroll, and Continue and Cancel stay in view.
- A port forward that fails to start (a port already in use, or a remote forward the server refuses) shows a notice in the terminal. Other engine log lines stay out.
- A slow name lookup for a remote forward no longer holds up the other sessions. The lookup runs on its own thread, and what the other side sends meanwhile is kept and delivered in order. At most 4 lookups run at once and 64 wait, for all sessions together; a connection beyond that is refused, and the event log says why.
- A key file or certificate on a drive that is slow or gone holds up only the session that uses it (#793). Other sessions and the window carry on, and the tab can be closed or disconnected at once. After 30 seconds the login goes on without the file, and the event log says so. In a tab or the SFTP window it takes about 60, since the key is first looked at before connecting. The file is read again for each connection, and wiped from memory once the login is over.
- A session that waits more than half a second for its key file says which file it is getting ready, along the bottom of its pane, on its tab and on its row in the sidebar (#899).
- An SSH agent that is busy or has stopped answering no longer holds up the other sessions, and closing the session that is waiting for it works at once. The agent gets 20 seconds to take a request, 60 to list its keys and 120 to sign. On Windows the 20 seconds cover only the wait for a free thread. After that the login goes on to its next method and the event log says so.
- Opening an SSH session or converting a key no longer stalls the other open sessions for seconds on a machine with a large temp folder. The random pool PuTTY builds for SSH is now built once per run, on the first SSH connect or key conversion, not again each time the last SSH session closes (#536).
- Saving or forgetting a host key no longer stalls the window or the other open sessions while another copy of linecon holds the known hosts file. The connection whose key is being saved goes on once it is saved (#794).
- A settings folder on a drive that has stopped answering no longer freezes the window while agent access is on or being turned on or off. An agent's call still waits until it is in the log before it is carried out, and it is refused if access was taken away while it waited. Quitting waits up to 2 seconds for the log to be finished and the token file removed (#870).
- Opening the log folder, the themes folder or the agent log no longer freezes the window when its drive has stopped answering, and neither does choosing a key file. The folder opens once the drive answers, and asking again before then says linecon is still waiting (#869).
- Renaming or removing an imported colour scheme no longer freezes the window when the settings folder's drive has stopped answering. The settings say "Renaming…" or "Removing…" next to the scheme until the drive answers, and another rename or removal waits for that one. Quitting waits for it the way it waits for an export (#872).
- With saved passwords in the encrypted file, unlocking them, changing the passphrase and removing them no longer freeze the window when the file's drive has stopped answering. The unlock box says it's looking for the file, and Skip works meanwhile. Quitting waits for a removal the way it waits for a password being saved. If the file has gone missing since it was found, linecon says so and no longer makes a new one from a passphrase typed once (#881).
- When a drive takes more than half a second to answer, the sidebar names the file or folder an import, export, file drop, SSH config import or Open folder is waiting for, and the message goes away once it answers (#895). Change passphrase opens after half a second with Cancel while it looks for the saved passwords file, and shows no notice first on a quick drive (#896).
- The sidebar says the same while a file or folder chooser waits for the folder it starts in, and while a host key is being forgotten (#900).
- Typing while linecon asks about unsaved settings on quit, or waits for them to be saved, no longer reaches the session behind the dialog (#897).
- When the server hangs up while the host key question is open, or while the key is being saved, the connection closes and says so. Before, the question stayed up and answering it left the session waiting for good (#809).
- A known hosts file on a slow disk or network share no longer stalls the window or the other open sessions while a host key is looked up or listed. Only the connection being made waits. The settings say that the file is being read until it answers (#810).
- When the known hosts file cannot be read while a connection is being made, or is missing after linecon has read or saved it in the same run, the host key is always asked about, even with "Always trust and remember new host keys" on, and the question says why. A file that linecon has not seen since it started still means a new host.
- When the known hosts file goes missing while linecon runs, saving or forgetting a host key no longer makes a new file without the other keys. The key is kept until linecon closes, the window says it was not saved, and it is saved with the next one if the file comes back. Restarting linecon starts a new file.
- The same goes for the file browser: when the server hangs up while its host key question or login prompt is open, the question goes away and the pane says why. Before, it stayed up until it was answered (#838).
- On Linux and macOS the first SSH connect or key conversion in a run no longer pauses every open session for seconds when /tmp holds many files. The random pool now takes its seed from the operating system's random source and no longer lists /tmp and the process table for extra entropy (#668).
- Converting an OpenSSH key that is slow to decrypt (one saved with a high round count, such as `ssh-keygen -a 500`) no longer pauses the other open sessions (#620). Loading a slow .ppk key at login still does.
- Opening several tabs at once on OpenSSH keys that need converting no longer makes some of the conversions fail with "unable to create key data structure" (#654).
- On Linux each SSH connection no longer leaves about 153 bytes of memory behind. The system's Kerberos library now stays open after the first SSH connection instead of being opened and closed for each one (#805).
- A connection the server closes is now always reported. With several sessions busy, one could stay marked as connected with no Disconnected bar, and a file transfer on it never ended (#878).
- The open tab stays readable when the window is set to Light or Dark and the session's terminal theme is the other (#883).
- A converted OpenSSH key is written under a temporary name and moved into place once whole. One left half written by an older version (a full disk, the app closed during the conversion) is converted again instead of failing every login until the key changes (#661).
- The Terminal page of global settings no longer jumps when the installed fonts finish loading: the "Looking for installed fonts" note sits beside the font list, so a click aimed a moment earlier still lands (#538).
- A terminal font that comes as one variable file now draws bold text in bold. It was drawn at the same weight as plain text.
- A failed update install keeps the update card open with what went wrong, that nothing was changed, and Try again, Open download page and Close (#345).
- The update question, offer and restart notice are a strip across the top of the window in front, above the terminal, which moves down while it shows. It no longer covers the first lines of output (#153).
- Each update notice draws its usual choice in the accent colour (Update, Restart now, Check automatically). When Update shows, Open download page is a quieter link (#154).
- An update notice has Skip this version. Checks at startup stop offering that version, but a newer one is still offered, and so is the skipped one when you choose Check for updates (#155).
- The keyboard stays where it was on a question, and on the disconnected bar, when the update notice appears or goes away.
- Choosing Later on a ready update leaves Restart to Update at the right of the menu bar, or at the top of the app menu on macOS. It and Check for Updates bring back the ready card instead of checking again (#156).
- An update offer has a What's new link to the release notes. It, and Open download page while Update is on offer, leave the offer open (#159).
- The window opens even when the settings folder is on a drive that does not answer. After two seconds it says which folder it is waiting for, and the sessions appear as soon as the drive answers. The window's size and place are not remembered for that run (#882).
- Global settings has "Check for updates when linecon0 starts". Ticking or unticking it also answers the first run question, which now says the choice can be changed there (#157).
- A stable release is still found when a newer alpha is listed above it.
- The first start after an update shows "Updated to linecon0 X" with a What's new link to that version's release notes (#774). It closes with Close or on its own after 20 seconds, and does not come back (#160).
- On Windows, the update's old `linecon.exe.old` is removed once the old program has closed, instead of staying until the next start (#7).
- An update no longer fails on Windows while a copy started before the last update is still running, and checking for updates brings a hidden install card back.
- Installing an update shows a bar with "12 MB of 31 MB", then "Verifying". Cancel stops it before anything is replaced, and Hide puts the card away until the update is ready (#158).
- While an update notice shows, the command palette lists its choices first, so it can be answered without the mouse. The notice is named by its title for screen readers (#161).
- The Jump host field suggests saved SSH sessions by name and address as you type. The stored text is still `user@host:port` (#339).
- Send Break has a shortcut: Ctrl+Shift+J (Cmd+J on macOS), shown in the Session menu and the command palette. Holding the keys sends one break, not a stream, and the keys are not sent to the device (#309).
- A saved login answers a prompt that asks for the username and the password together, once per connection. A prompt with any other question still goes to the person (#374).
- A serial session no longer shows a Login it can never use, in its settings or in New session. Telnet and Raw sessions say the login is for the jump host only (#360).
- A bell from the device flashes the pane. A bell in a tab out of sight also puts "bell" on that tab until it is looked at, and asks the system for attention (taskbar, dock or urgency hint). A stream of bells flashes at most once a second. Settings, Terminal bell turns it off. "Also play the system alert sound" adds the system sound (also at most once a second, and it works with the flash off).
- Over a light terminal theme the mouse pointer is drawn by linecon in the text colour, so it no longer vanishes on desktops whose I-beam is light (#760).

## In progress
- Fixes from real use on macOS.

## Next
- Whatever real use of the window turns up.

## Blocked
- Windows signing: the SignPath Foundation declined for now, wanting more public visibility. See #5.

## Known gaps
- The self-update check in CI covers the bare program, and on Windows and macOS it clicks the update offer in the real
  window. Replacing the macOS app bundle is still checked by hand. So is a real GitHub download over TLS: on Linux with
  `tests/update/real_update_linux.py`, once per release (`tests/update/README.md`).
- On Windows, CI drives the host-key card, the password prompt, a refused connection, drag select, double-click and clearing a selection with real input (`tests/desktop/windows_dialogs.py`). On macOS the same checks run, plus the multi-line paste warning (`tests/desktop/mac_dialogs.py`, against a throwaway local account and sshd). Drag anchors about 6 px late (#92).
- Dragging a selection above or below the pane scrolls the view and extends the selection, faster the further out the pointer is (#205).
- OpenSSH private keys are converted once for PuTTY, kept beside the settings. Keys PuTTY cannot import, such as hardware-backed
  ones, still need an agent.
- A .ppk key saved with heavy Argon2 settings pauses the other open sessions while it is decrypted at login, because PuTTY loads it on the thread every session shares. OpenSSH keys are converted off that thread and do not pause anything (#620).
- A key passphrase that opened a key is kept in memory until linecon0 quits, so later tabs and splits on the same key
  don't ask again. It is never written to disk, and it is dropped when the key file changes. The file browser uses it
  too, or the saved one, and sends it once before asking. It also converts OpenSSH keys, and a passphrase typed there
  is kept for later tabs. Keeping it does not wait for the drive the key file is on (#835).
- PuTTY does not read ~/.ssh/config. Use the import command.
- Windows and macOS do not run the Docker legacy test, because hosted runners lack a Linux
  container runtime. They run the loopback tests, and the protocol code is shared.
- On Windows, Ctrl+V with an empty clipboard reaches the device: egui-winit drops the press, so the release of V stands in for it (only caught while Ctrl is still held).
- The system clipboard on macOS awaits confirmation on a build that has the clipboard fix.
- OS secret stores are automatically tested on Windows, and on Linux against GNOME Keyring in a container
  (`tests/secret-service/run.sh`). KWallet, and the desktop's own unlock prompt, are not covered. Keychain is confirmed
  by hand on a real Mac: a saved login appears under the service `linecon0` in the login keychain.
- Pageant and the 1Password agent are untested.
- Importers are tested against samples written from the formats, not exports from real installs.
- MCP is tested with its own client code and has not been run against a real MCP client.
- `linecon0 -h` prints the usage and exits 0, like `--help` (and `/?` on Windows).
- Saved passwords are not used through a jump host, because the prompt may be the jump host's. The prompt card says so (#338).
- Notices that carry a count read as one for one: "Imported 1 session and 1 login", "Added 1 snippet".
- Snippet export and program import notices name what was counted and where it went, a failed export names the file and the reason, and the export item is hidden when there are no snippets.
- Exporting sessions or snippets opens the system save dialog, starting in Downloads with the usual file name. Cancelling writes nothing and shows no message. Exporting over an existing file replaces it only once the new one is written in full, so a full disk leaves the old export as it was (#1084).
- The Jump host field shows `user@host:port` as its hint, says user and port are optional, and explains a mistake in a sentence.
- The keyboard reaches the Jump host suggestions: Tab walks them, Enter picks one, and Tab goes on to the rest of the sheet (#916).
- Tabs shortened to fit keep what tells them apart: a host name shows its first label whole (`core-switch-01` for `core-switch-01.example.net`), and other long names lose their middle, so the end still shows (#291).
- Import errors name the file, not its whole path (the path is in the tooltip), and a file nothing can import says what can be. A .json file that is not a colour scheme says which colour was missing or that it is not valid JSON. Several files dropped together get one report that names every file that failed. An SSH config with only wildcard entries says so. Import errors have a Dismiss button and go by themselves after 30 seconds (#190 to #194, #196).
- File, Import… opens a file chooser for anything a drop can import, and several files can be picked at once. Find or Connect has the same item ("Import from a file…"). On Windows, File also has Import PuTTY Sessions and Import KiTTY Sessions, from the registry (#232, #234).
- Holding a file over the window outlines it and says what a drop will do: upload, import sessions, add snippets or use as a colour scheme.
- Renaming an imported colour scheme from the keyboard leaves the keyboard on that scheme's row, and removing one moves it to "Open themes folder". The question about a scheme in use takes the keyboard, and "Keep" gives it back.
- The key passphrase prompt, in a terminal and in the file browser, says "Passphrase" and shows the key's full path when you hover the label (#312, #468).
- A sign-in prompt answered with Remember ticked saves the username and the password to the login, and the same prompt is answered from it on reconnect (#374).
- A password prompt that comes back says why in the warning colour: the saved password was refused, or the one just typed was. After a refused saved password, "Update the saved password" starts ticked and replaces it once the device accepts the new one.
- The main window's title names the active session, like extra windows do, and macOS no longer adds its own tab bar under the title bar (#489, #239).
- A hidden password or passphrase field says "Caps Lock is on" while it has the keyboard and Caps Lock is on (Windows and macOS; Linux gives programs no way to ask) (#469).
- A pane can be moved out of a split into a tab of its own, still connected, from the Session menu, the palette, the tab's right-click menu and the pane's own right-click menu, which moves the pane it was opened over. Split Right and Split Down from the pane's right-click menu now put the new pane in the tab. The drop preview says Split when a drop will split a pane (#488). A pane in a split also has a handle at the middle of its top edge, shown while the pointer is over the pane: drag it to the tab row for a tab of its own, near another pane's edge to split that pane, or out of the window for a new window. Only that pane moves; the rest of its split stays. The tab row shows during the drag even with one tab.
- Right-click a tab for Close, Close Other Tabs, Close Tabs to the Right, Reconnect, Duplicate, Split Right and Split Down, which act on the tab you clicked without bringing it to the front (#187). Closing several tabs that hold connected sessions asks once.
- The "Open ... again" offer stays until it is used or linecon quits, skips sessions already open, and is also File > Reopen Last Sessions and a palette command (greyed or hidden when nothing is left) (#245).
- The "Open ... again" offer brings the window back as it was: the same tabs in order, their splits and sizes, two panes on one saved session, and quick connections by host and user (never a password). If a pane cannot come back, a line under the offer says how many, including quick serial panes, which are not kept because their line settings would be lost (#276).
- File > Reopen Closed Tab (Ctrl+Shift+Alt+T, Cmd+Shift+T on macOS, and in the palette) brings back the tab closed last, with its splits, sizes and focused pane, reconnecting each pane. It steps back through the last ten closed tabs, including the tabs of a closed window. A quick serial line comes back with its speed and parity. A pane whose saved session was deleted is left out and the window says how many. Nothing is written to disk and no password is kept (#244).
- The open tab and its close button are brought back into view when the tab row gets narrower (a smaller window, a wider sidebar), and the all-tabs list opens scrolled to the open tab (#289, #290).
- The open tab also stays in view when marks on another tab (new output, a bell, a transfer) widen it and push the row along. A row scrolled away from the open tab by hand stays where it is (#909).
- The open tab is filled with its terminal's background and underlined, and a tab's close button sits just after its title. Other tabs show their close button only while the pointer is over them (#128).
- Choosing a theme in the palette says "Global theme is now ..." and names the open session when it keeps another theme, and from where. Dropping a colour scheme says it was added or updated and made the global theme (#285, #288).
- The palette lists "Theme for this session: ..." (sets that session's own theme) next to "Global theme: ...", and only the global ones when no session is open. The theme in use in each list is marked "(in use)" (#285).
- Global settings, Terminal lists the imported colour schemes with a Remove button each and an Open themes folder button. Removing one that is in use asks first and says how many, and they go back to their inherited theme and the global theme to the default. Each also has a Rename button: the name changes in the saved file and in everything that used it (#287).
- Importing a colour scheme file that is already in linecon's own themes folder no longer empties it (#873).
- Importing a colour scheme from a file with the same name as an earlier one keeps both. The second copy takes the next free name in the themes folder. An update to a scheme replaces the older one, whatever either file is called.
- An imported colour scheme named like a built-in one is listed as "Name (imported)", so it can be picked and removed, and is still there after a restart.
- A Windows Terminal scheme with no name inside, or a blank one, is called after its file. Two such files used to be one scheme called "Imported", and the second removed the first.
- The Theme list shows a swatch of each theme (background, text, red, green, yellow, blue) and marks it Light or Dark. The palette's theme entries show the same swatch and say Light or Dark too, so searching "dark" finds them. Moving through the open list with the arrow keys or the pointer previews each theme in the terminal; Esc puts the old one back and Enter or a click keeps the new one (#286).
- Terminal setting "Backspace sends": Delete (^?, the default) or Ctrl+H (^H), global, per folder or per session. Ctrl+Backspace sends the other one (#308). The PuTTY, KiTTY and SecureCRT importers carry over a Ctrl+H choice.
- Terminal setting "Character set": UTF-8 (the default, bytes pass through untouched), ISO-8859-1, ISO-8859-15 or Windows-1252, global, per folder or per session. What the device sends is converted to UTF-8 for the screen and the log, and what you type is converted back; a character the set lacks goes as `?`. A changed set applies from the next connection, so an open session keeps the one it started with until it reconnects (#703).
- Terminal setting "Show output without colour": off by default. When on, everything the device prints uses the theme's own text and background colours; bold, underline and reverse video still show, and highlighting waits while it is on. Global, per folder or per session (#707).
- Terminal setting "Right-click": Paste (the default) or a menu with Copy and Paste, global, per folder or per session (#307). Backspace sends and Right-click follow a change at once in open sessions.
- The command line help lists `linecon --open <session name or link>`, which starts the window with that session open.
- Global settings, Terminal has a Window appearance row (Follow theme, Light, Dark), and the palette marks the one in use (#284).
- The close question and the other yes/no dialogs (delete a session, open every session in a folder) put their buttons at the right, Cancel then the action, with the action first on Windows. "Don't ask again" now says it covers quitting and closing tabs and panes, and where to turn it back on (#293, #294).
- Every dialog has one main button, filled with the accent colour and named as the default to a screen reader. Enter takes it and Esc cancels. It is the safe choice: Keep before a delete, Cancel for a host key that changed, Trust and remember for a new one, Continue for a password, Unlock for the passphrase and Connect in session settings. Enter in New session now saves and connects (#107).
- Dark themes: accent text on a selected row (folder names, a transfer mark) is lightened until it reads (#902).
- Password and host key cards stay over their pane and are at most 560 wide. Dialogs for the whole window (About, the passphrase dialogs, New session, the delete question, the session manager when drawn inside the main window) open centred below the menu bar over a dimmed window, never over the menus (#108).
- Closing About, a question or any other dialog for the whole window gives the keyboard back to the control or terminal that had it, and a search that was half typed goes on where it stopped. In About, Enter opens Diagnostics when the keyboard is on it, and closes About otherwise (#1057).
- Closing Find or Connect, the new tab picker or the command palette without choosing anything gives the keyboard back the same way.
- A login made with "New login" in the settings is dropped when the settings close, or when another is made, if nothing was entered into it, and the keyboard goes to its Username field (#280).
- The login form says what each field is for: "Name in linecon" (hint: shown in the login list) comes first, then "Username" (hint: sent to the device). The button that makes a login reads "Add login", so it is not mistaken for the selected "New login". The key file has a Browse… button that opens the system chooser in `~/.ssh` (#133 #134 #135). The boxes below keep the keyboard when the key file or passphrase line appears (#992).
- The warning under the log folder field no longer takes the keyboard from the fields below it when it appears or goes away.
- After a mistake in the Change passphrase dialog, the keyboard is in the field to type again.
- "All logins" rows read like `ops · netops · password saved · used by 14 sessions`, so two logins can be told apart and an unused one found without opening each (#281).
- A key file path that does not exist, or is not a .ppk or OpenSSH key, gets a warning under the field. The path is still saved as typed (#282). The file is looked at on its own thread, so a share that has stopped answering does not freeze the window; the form says it is still waiting for the file, and the line under the field keeps its place so the buttons below do not move when the answer comes (#830).
- A typed password in a login says "Not saved yet" beside a highlighted "Save password" until it is saved (#283).
- New session asks whether to save a password that was typed but not saved, before it saves the session (#983).
- Session > Disconnect (and the palette) ends the connection and keeps the tab and its text, without the automatic reconnect (#247).
- Closing the settings sheet with a typed, unsaved password asks "Save the password for ...?" with Save, Don't save and Cancel (#283).
- Next Tab, Next Pane, Previous Pane and Copy are greyed in the menus when there is nothing for them to act on (#173).
- A file transfer running in a tab you are not looking at shows its percent on that tab, and in the all-tabs list (#226).
- A download holds its file name from the moment it starts, so the same name downloaded from two tabs, or asked for twice in one, gives two files such as `startup.cfg` and `startup (1).cfg`. The download folder is looked at by the transfer's own thread, so a folder on a network drive that has stopped answering does not freeze the window (#953).
- A download that arrives whole but can't be given its final name keeps its `.part` file, and the error says the file was downloaded and where it is (#955).
- The sidebar's transfer mark sits beside the settings button instead of under it (#906).
- A running transfer reads like `Downloading 393.2 MB of 1.9 GB (20%), 4.1 MB/s, about 6 min left`, and the bar animates when the size is not known (#214).
- A transfer also shows on its session's row in the sidebar, and a transfer that ends in a tab you are not looking at reads `transfer done` or `transfer failed` there until you look (#226).
- Choosing a file with Upload while the file browser is asking a question no longer replaces that question: it says to answer first, as a dropped file does.
- An upload asks before it replaces a file that reached the device after the folder was listed. Before, only files already in the list were asked about. Replace always goes to the folder the question was about, even if another one is open by then (#1088).
- A file browser question goes away the moment it is answered. Before, a second click on Continue, or on a host key button, while the connection was still picking up the first answer could queue a stray answer for the next question.
- Session > Previous Tab (Ctrl+Shift+Tab, Control on a Mac too) goes back one tab, round from the first to the last, and is in the command palette. Ctrl+Shift+Tab used to go forward (#163).
- A session that ends shows "Disconnected: <reason>" with Reconnect and Close as one bar along the bottom of the pane, so the output above it stays readable. Failures and questions still use the card (#184). A long reason gets rows of its own above the buttons and scrolls, so the buttons stay in the window at any size.
- About linecon0 keeps the frame timing and redraw causes behind a closed "Diagnostics" heading, so the box reads as name, author, version and licence (#129).
- The "agent can read this" words no longer draw over the bottom of the terminal. The tab carries an "agent" marker with a tooltip, and the pane keeps its coloured edge (#130).
- Notices ("Logging to ...", imports, errors) show in one strip along the bottom of the window, in the session manager too. They no longer sit in the sidebar and push the session list down (#114).
- A first connection that fails reads "Couldn't connect to <target>: <reason>" with Try again and, for a typed address, Edit, which puts the text back in the quick connect box. The box takes the keyboard, and the window it is in (the main one or the session manager) comes to the front. "Disconnected" and Reconnect are for sessions that were connected (#185).
- Connection state is shown by shape as well as colour: a filled dot is connected, a ring is connecting, a crossed red ring is disconnected. The tab dot and the sidebar row have hover text, and a tab's accessible name includes its state (#186). A tab or session that never connected says "Couldn't connect" there, not "Disconnected" (#662).
- The tab row shows as soon as one session is open, with its name, close button, "+" for a new tab and the all-tabs list, so the window always says what it is connected to. The first screen with nothing open has no row (#106). A tab that ended says why in plain words, such as "the device only offers older encryption" or "no access to /dev/ttyUSB0", and its card keeps PuTTY's own wording.
- With no saved sessions the sidebar shows New session and Import… buttons under the text, and the first screen says to choose + then New session (#126).
- In settings, each on/off setting is one row with its checkbox beside the words, and clicking the words toggles it (#105).
- On Windows and Linux the menu titles are plain text with a highlight on hover, not bordered buttons (#109)
- On Windows and Linux, About is the last item of Help, Import SSH Config ends in an ellipsis like the other chooser items, Quit shows Ctrl+Shift+Q and works, and the menus are wide enough to keep shortcuts clear of their labels (#110)
- The search bar shows which match you are on and how many there are ("2 of 17") or "No matches", and its buttons have tooltips and names: Previous match (Enter), Next match (Shift+Enter), Close search (Esc) (#125).
- Tab walks the search bar from the field rightwards, and Esc closes it from any of its controls (#828).
- The current search match stays highlighted on its own text while output scrolls (#947).
- On macOS, every window that can be resized says it can go full screen as soon as it is created. Without that, AppKit was seen changing its own answer while it drew the title bar (#699).
- In a small window, long warnings and errors in the file browser scroll instead of pushing the buttons out of the panel (#888).
- The file list no longer draws over the Delete question and the other file browser forms in a narrow window (#889).
- A transfer's speed and time left are written under its progress bar, where they are no longer cut off (#890).
- A host key or Diffie-Hellman group from a server that cannot be right (an even modulus, a wrong length, a group outside 1024 to 8192 bits) ends that connection with an error.
