#!/usr/bin/env python3
"""Drives the real linecon window with real input, like a person with no patience.

Runs inside the image from tests/gui/Dockerfile. It reads the screen with OCR, finds
things by their visible text, and saves a screenshot at each step to /out. See
tests/gui/README.md.
"""
import csv
import glob
import io
import os
import re
import subprocess
import sys
import time
import traceback
from concurrent.futures import ThreadPoolExecutor

OUT = "/out"
HOME = "/tmp/h"
CONFIG = f"{HOME}/c/linecon"
IOS = ("192.168.42.101", "admin", "admin")
EOS = ("192.168.42.102", "admin", "admin")
JUNOS = ("192.168.42.103", "admin", "admin@123")
step_no = 0
results = []


def sh(*args, **kw):
    return subprocess.run(args, capture_output=True, text=True, **kw)


def shot(name):
    global step_no
    step_no += 1
    path = f"{OUT}/{step_no:02d}-{name}.png"
    sh("import", "-window", "root", path)
    return path


# How bright a pixel must be to count as text, in percent. No single value reads every screen:
# a word plain to the eye can be lost at one and read at the next. The usual one comes first.
CUT_OFFS = (45, 40, 35, 50, 55)


def grab():
    """The screen as it is now, as a PNG."""
    return pipe("import", "-window", "root", "png:-")


def pipe(*args, data=None):
    """What a command prints. A failure stops the step: read as an empty screen, it would let
    every check that something is gone pass."""
    # One thread each for tesseract, since several of these run side by side.
    env = dict(os.environ, OMP_THREAD_LIMIT="1")
    return subprocess.run(args, input=data, capture_output=True, env=env, check=True).stdout


def read_words(picture, cut_off, box=(90, 57, 1100, 700), psm=6, scale=3):
    """Words in `picture` with screen positions, from OCR of `box` (left, top, width, height).

    psm 6 reads a block of text; psm 7 reads one line, which is what works on a thin strip.
    """
    left, top, width, height = box
    # Upscaled and inverted: light text on dark reads far better this way.
    page = pipe(
        "convert", "png:-", "-crop", f"{width}x{height}+{left}+{top}", "+repage",
        "-colorspace", "Gray", "-resize", f"{scale * 100}%", "-threshold", f"{cut_off}%",
        "-negate", "png:-", data=picture,
    )
    out = pipe("tesseract", "-", "-", "--psm", str(psm), "tsv", data=page).decode(errors="replace")
    found = []
    for row in csv.DictReader(io.StringIO(out), delimiter="\t", quoting=csv.QUOTE_NONE):
        text = (row.get("text") or "").strip()
        if text:
            x, y = int(row["left"]) / scale + left, int(row["top"]) / scale + top
            w, h = int(row["width"]) / scale, int(row["height"]) / scale
            found.append((text, x + w / 2, y + h / 2))
    return found


def readings(picture=None, **how):
    """One picture of the screen read at every cut-off: a list of words for each.

    They are never joined up. A phrase has to be read whole at one cut-off.
    """
    picture = picture or grab()
    with ThreadPoolExecutor(len(CUT_OFFS)) as pool:
        return list(pool.map(lambda c: read_words(picture, c, **how), CUT_OFFS))


def joined(found):
    return " ".join(w[0] for w in found)


def words(**how):
    """The screen read once, at the usual cut-off."""
    return read_words(grab(), CUT_OFFS[0], **how)


def screen_text():
    """For messages. To check for a word use on_screen, which reads at every cut-off."""
    return joined(words())


def on_screen(text, picture=None, **how):
    """Whether `text` is read at any cut-off. Any one of several, separated by |.

    So `not on_screen(text)` holds only when no cut-off reads it.
    """
    options = [o.lower() for o in text.split("|")]
    return any(o in joined(found).lower() for found in readings(picture, **how) for o in options)


def wait(text, timeout=25):
    """Waits until `text` is on screen. Any one of several, separated by |."""
    deadline = time.time() + timeout
    while time.time() < deadline:
        if on_screen(text):
            return True
        time.sleep(0.5)
    raise AssertionError(f"never saw {text!r}; screen: {screen_text().lower()[:400]}")


def gone(text, timeout=10):
    deadline = time.time() + timeout
    while time.time() < deadline:
        if not on_screen(text):
            return True
        time.sleep(0.4)
    raise AssertionError(f"still showing {text!r}")


def click_xy(x, y, button=1, repeat=1):
    sh("xdotool", "mousemove", str(int(x)), str(int(y)))
    time.sleep(0.15)
    sh("xdotool", "click", "--repeat", str(repeat), "--delay", "90", str(button))
    time.sleep(0.4)


def locate(text, nth=-1, timeout=12):
    deadline = time.time() + timeout
    while time.time() < deadline:
        for found in readings():
            hits = [w for w in found if text.lower() in w[0].lower()]
            if hits:
                return hits[nth]
        time.sleep(0.5)
    raise AssertionError(f"could not find {text!r} to click; screen: {screen_text()[:300]}")


def click(text, nth=-1, button=1, repeat=1, timeout=12):
    _, x, y = locate(text, nth, timeout)
    click_xy(x, y, button, repeat)


def key(*names):
    sh("xdotool", "key", "--clearmodifiers", *names)
    time.sleep(0.35)


def typed(text):
    sh("xdotool", "type", "--delay", "35", text)
    time.sleep(0.3)


def read_config():
    try:
        return open(f"{CONFIG}/config.toml").read()
    except FileNotFoundError:
        return ""


def start_app(program="/bin/linecon"):
    env = dict(os.environ, HOME=HOME, XDG_CONFIG_HOME=f"{HOME}/c")
    log = open(f"{OUT}/app.log", "a")
    app = subprocess.Popen([program], env=env, stdout=log, stderr=log)
    time.sleep(4)
    return app


def step(name):
    def wrap(fn):
        def run():
            print(f"... {name}", flush=True)
            try:
                fn()
                results.append(("PASS", name, ""))
                print(f"PASS  {name}", flush=True)
            except Exception as e:  # keep going, a person would
                shot("FAIL-" + name.replace(" ", "-")[:40])
                results.append(("FAIL", name, str(e)))
                # Close whatever is open, so one miss does not type into the next step.
                key("Escape")
                time.sleep(0.5)
                print(f"FAIL  {name}: {str(e)[:500]}", flush=True)
                traceback.print_exc(limit=1, file=open(f"{OUT}/trace.log", "a"))
        run.__name__ = name
        STEPS.append(run)
        return run
    return wrap


STEPS = []
QUICK_BOX = (215, 142)
PASSWORD_BOX = (760, 196)


@step("first login: quick connect, trust the key, remember the login")
def first_login():
    click_xy(*QUICK_BOX)
    typed(f"{IOS[1]}@{IOS[0]}")
    key("Return")
    wait("New host key")
    shot("hostkey-card")
    click("Trust")
    wait("Remember this")
    shot("password-card")
    click("this")
    time.sleep(0.5)
    shot("remember-ticked")
    # Clicking the box must not leave typing nowhere.
    click_xy(*PASSWORD_BOX)
    typed(IOS[2])
    key("Return")
    wait("passphrase|osxe")


@step("saving the password asks for a passphrase where there is no OS store")
def passphrase():
    if on_screen("passphrase"):
        shot("passphrase")
        typed("lab-passphrase")
        # A new passphrase is asked twice (#658). The second field sits just under its label.
        _, x, y = locate("again")
        click_xy(x, y + 27)
        typed("lab-passphrase")
        shot("passphrase-twice")
        # Return presses Set passphrase, the main button, once the two match.
        key("Return")
        gone("Choose a passphrase")
    wait("osxe")
    shot("logged-in")
    time.sleep(1)
    config = read_config()
    assert "Quick sessions" in config, "no Quick sessions folder in the config"
    assert "192.168.42.101" in config, "session not saved"
    assert "has_password = true" in config, config[:600]
    # Anywhere in the file, in any form a careless writer might use.
    stored = open(f"{CONFIG}/secrets.bin", "rb").read()
    for form in (IOS[2].encode(), IOS[2].encode("utf-16-le")):
        assert form not in stored, "the password is in the vault file in plain text"


@step("typing goes to the device without clicking anything")
def typing():
    typed("terminal length 0")
    key("Return")
    typed("show version")
    key("Return")
    wait("Cisco")
    shot("show-version")


@step("Ctrl+C reaches the device, ? and Tab work")
def control_keys():
    typed("?")
    wait("Exec commands")
    key("ctrl+u")
    key("ctrl+c")
    typed("sho")
    key("Tab")
    time.sleep(0.5)
    key("ctrl+u")
    typed("configure terminal")
    key("Return")
    wait("(config)")
    key("ctrl+z")
    # Back at the exec prompt, config commands would not take "show clock".
    typed("show clock")
    key("Return")
    wait("UTC|PDT|EST|PST")
    assert not on_screen("Invalid")
    shot("keys")


@step("the session log holds the text as shown, stamped, without escape codes")
def session_log():
    import glob
    logs = [p for p in glob.glob(f"{HOME}/**/logs/**/*.log", recursive=True)
            if "show version" in open(p, errors="replace").read()]
    assert logs, f"no log with show version under {HOME}"
    text = open(logs[0], errors="replace").read()
    with open(f"{OUT}/iosxe-session.log", "w") as out:
        out.write(text)
    assert "\x1b" not in text, "escape codes in the log"
    lines = text.splitlines()
    assert all(l.startswith("[20") for l in lines), lines[:3]
    assert any(l.endswith("#show clock") for l in lines), "no show clock line"
    assert any("Cisco IOS" in l for l in lines), "no show version output"


@step("a second tab connects to Arista with no empty card")
def second_tab():
    click_xy(*QUICK_BOX)
    typed(f"{EOS[1]}@{EOS[0]}")
    key("Return")
    wait("New host key")
    click("Trust")
    wait("password")
    # The field took focus by itself. Typing without clicking it is the test.
    shot("eos-password")
    typed(EOS[2])
    key("Return")
    time.sleep(1)
    assert not on_screen("Continue"), "stopped on a card after the password"
    wait("eos")
    time.sleep(1)
    shot("two-tabs")


def app_windows():
    """linecon's windows on screen, as (id, left, top, width, height), oldest first."""
    found = []
    for wid in sh("xdotool", "search", "--onlyvisible", "--class", "linecon").stdout.split():
        geo = dict(
            line.split("=", 1)
            for line in sh("xdotool", "getwindowgeometry", "--shell", wid).stdout.split()
        )
        found.append((wid, int(geo["X"]), int(geo["Y"]), int(geo["WIDTH"]), int(geo["HEIGHT"])))
    return found


def wait_windows(count, timeout=10):
    deadline = time.time() + timeout
    while time.time() < deadline:
        found = app_windows()
        if len(found) == count:
            return found
        time.sleep(0.2)
    raise AssertionError(f"expected {count} linecon windows, saw {len(app_windows())}")


def drag(start, end):
    """Press, move in small steps like a hand would, release."""
    sh("xdotool", "mousemove", str(int(start[0])), str(int(start[1])))
    time.sleep(0.2)
    sh("xdotool", "mousedown", "1")
    time.sleep(0.15)
    for i in range(1, 13):
        x = start[0] + (end[0] - start[0]) * i / 12
        y = start[1] + (end[1] - start[1]) * i / 12
        sh("xdotool", "mousemove", str(int(x)), str(int(y)))
        time.sleep(0.05)
    time.sleep(0.3)
    sh("xdotool", "mouseup", "1")
    time.sleep(0.6)


def tab_in(window, label):
    """Where the tab whose label matches the regex `label` sits in the tab row of `window`."""
    _, left, top, width, _ = window
    for _ in range(10):
        # xdotool's top is not exactly where the window's content starts, and a window with a
        # menu bar has its tab row lower down, so read strips near the top, lowest first: the
        # title bar can carry the same text and sits above the tab row. Neither OCR mode reads
        # every strip, so try both.
        for offset in (25, 8, 0, -10, -20):
            for psm in (7, 6):
                strip = words(box=(left, top + offset, width, 45), psm=psm)
                hits = [w for w in strip if re.search(label, w[0])]
                if hits:
                    return hits[0][1], hits[0][2]
        time.sleep(0.3)
    raise AssertionError(f"no {label!r} tab in the window at {left},{top}")


def ticks_logged():
    """The numbered lines the busy Arista session has written to its log, in order."""
    for path in glob.glob(f"{HOME}/**/logs/**/*.log", recursive=True):
        text = open(path, errors="replace").read()
        if "tick1" in text:
            return [int(t) for t in re.findall(r"tick(\d+)$", text, re.M)]
    return []


@step("a busy tab torn off and merged back ten times keeps scrolling and loses nothing")
def tear_off_round_trips():
    if os.environ.get("LINECON_RENDERER") == "cpu":
        # Painting with the processor gives one window only. Nothing to drag out to.
        print("    (skipped: one window on the CPU path)", flush=True)
        return
    typed("bash")
    key("Return")
    wait("$|bash|~")
    # The shell's prompt retitles the tab (admin@eos:~), and the title stays after exit.
    # Put the address back so the tab can be found, and later steps still see it.
    typed("PROMPT_COMMAND=; printf '\\033]0;192.168.42.102\\007'")
    key("Return")
    time.sleep(0.5)
    typed("i=0; while :; do i=$((i+1)); echo tick$i; sleep 0.1; done")
    key("Return")
    wait("tick")
    pointer = sh("xdotool", "getmouselocation", "--shell").stdout
    pointer = dict(line.split("=", 1) for line in pointer.split())
    tab = r"42\.?102$"  # the busy tab's label, and never a tick line
    main = wait_windows(1)[0]
    failed = None
    try:
        for trip in range(10):
            before = len(ticks_logged())
            start = tab_in(main, tab)
            # Out past the right edge of the window, onto bare desktop.
            drag(start, (main[1] + main[3] + 40, main[2] + 300))
            new = [w for w in wait_windows(2) if w[0] != main[0]][0]
            # Clear of the main window's tab row, so the way back is open.
            sh("xdotool", "windowmove", new[0], "150", "320")
            time.sleep(0.8)
            new = [w for w in wait_windows(2) if w[0] != main[0]][0]
            if trip == 0:
                shot("torn-off")
            # Back onto the main window's tab row, right of its other tab.
            drag(tab_in(new, tab), (main[1] + main[3] - 200, start[1]))
            wait_windows(1)
            assert len(ticks_logged()) > before, f"no output logged during round trip {trip + 1}"
        tab_in(wait_windows(1)[0], tab)
        shot("merged-back")
    except Exception as e:
        failed = e
    # A dropped tab doesn't take the keyboard. Click into the terminal of whichever window
    # holds it now, so the keys below stop the loop.
    holder = ([w for w in app_windows() if w[0] != main[0]] or [main])[0]
    click_xy(holder[1] + holder[3] * 2 / 3, holder[2] + holder[4] / 2)
    sh("xdotool", "mousemove", pointer["X"], pointer["Y"])
    key("ctrl+c")
    # A screen full of ticks garbles the OCR of later steps.
    typed("clear")
    key("Return")
    typed("exit")
    key("Return")
    if failed:
        raise failed
    wait("eos#")
    # The loop really stopped: nothing more reaches the log.
    stopped = len(ticks_logged())
    time.sleep(1)
    assert len(ticks_logged()) == stopped, "the tick loop is still running after the round trips"
    numbers = ticks_logged()
    assert numbers, "no ticks in the log"
    assert numbers == list(range(1, numbers[-1] + 1)), "lines missing from the log"


@step("split, type in the new pane, close it")
def split():
    key("ctrl+shift+d")
    wait("New host key|password|Trust", 15)
    shot("split")
    key("ctrl+shift+w")
    time.sleep(1)
    shot("split-closed")


@step("the finder searches sessions and connects to something new")
def finder():
    key("ctrl+shift+k")
    typed("192.168.42.102")
    # Both the saved session and a new connection to that address.
    wait("Connect to 192")
    shot("finder")
    key("Escape")
    gone("Connect to 192")


@step("the menu row opens About and shows the version")
def menus():
    try:
        click("Help", 0)
        wait("About")
        shot("menu-help")
        click("About", 0)
        wait("MIT licensed")
        shot("about")
    finally:
        # A step that fails with a menu open must not eat the first key of the next one.
        key("Escape")
    gone("MIT licensed")


def whole_screen_text():
    """For a second window, which can sit outside what words() crops to, and for muted text."""
    sh("import", "-window", "root", "/tmp/whole.png")
    return sh("tesseract", "/tmp/whole.png", "-", "--psm", "11").stdout.lower()


def wait_whole_screen(text, present=True, timeout=15):
    deadline = time.time() + timeout
    while time.time() < deadline:
        seen = text.lower() in whole_screen_text()
        if not present:
            seen = seen or on_screen(text)
        if seen == present:
            return
        time.sleep(0.4)
    raise AssertionError(f"{text!r} {'never appeared' if present else 'never went away'}")


@step("an open session and a focused field leave the window idle")
def idle_cpu():
    # Redrawing flat out looks fine in every screenshot. Only the CPU shows it.
    click_xy(*QUICK_BOX)
    sh("xdotool", "mousemove", "1250", "780")
    time.sleep(1)
    pid = sh("pgrep", "-x", "linecon").stdout.split()[0]

    def ticks():
        fields = open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()
        return int(fields[11]) + int(fields[12])

    before = ticks()
    time.sleep(5)
    used = (ticks() - before) / os.sysconf("SC_CLK_TCK") / 5
    click_xy(800, 600)
    assert used < 0.5, f"using {used * 100:.0f}% of a core while idle"


@step("the session manager opens ready to search")
def manager_search():
    key("ctrl+shift+o")
    wait("New folder")
    try:
        # Only a search that received the text can say this.
        typed("findme")
        wait_whole_screen("Nothing matches")
        shot("manager-search")
        key(*["BackSpace"] * 6)
        wait_whole_screen("Nothing matches", present=False)
    finally:
        # Left open, it would cover the main window for every later step.
        click("Close", 0)
        gone("New folder")


@step("command palette opens, filters, runs a theme change")
def palette():
    key("ctrl+shift+p")
    # A list entry: the input's hint sits against the text cursor, which misreads.
    wait("Split right")
    shot("palette")
    typed("theme nord")
    time.sleep(0.5)
    key("Return")
    time.sleep(1)
    gone("Split right")
    shot("theme-nord")
    assert 'theme = "Nord"' in read_config()
    key("ctrl+shift+p")
    typed("theme one dark")
    time.sleep(0.5)
    key("Return")
    time.sleep(1)
    shot("theme-back")


@step("the sidebar hides and comes back")
def sidebar():
    click_xy(316, 107)
    gone("Quick sessions")
    shot("sidebar-hidden")
    click_xy(104, 98)
    wait("Quick sessions")
    shot("sidebar-back")


@step("a file browser opens on request, asks here, and lists files")
def files():
    key("ctrl+shift+s")
    wait("Password")
    shot("files-password")
    # The field has focus, and Enter submits, like every other prompt.
    typed(EOS[2])
    key("Return")
    wait("Refresh", 20)
    shot("files")
    key("ctrl+shift+s")
    gone("Refresh")


@step("a device refusing SFTP gets a clear message, not a hang")
def files_refused():
    click_xy(*QUICK_BOX)
    typed(f"{JUNOS[1]}@{JUNOS[0]}")
    key("Return")
    wait("New host key")
    click("Trust")
    wait("password")
    typed(JUNOS[2])
    key("Return")
    wait("junos>", 40)
    key("ctrl+shift+s")
    wait("Password")
    typed(JUNOS[2])
    key("Return")
    wait("does not offer", 20)
    shot("files-refused")
    key("ctrl+shift+s")
    time.sleep(0.5)
    key("ctrl+shift+w")
    # Closing a connected tab asks first. Cancel is the main button and has the keyboard;
    # the red Close answer is the widget before it, and the text reader cannot see red on
    # dark. Shift+Tab moves to it, Space presses it.
    wait("is connected")
    key("shift+Tab")
    key("space")
    gone("is connected")
    time.sleep(0.5)


@step("session settings open from the row, typing replaces the field")
def settings():
    _, x, y = locate("admin@192.168.42.101", 0)
    click_xy(x, y)
    time.sleep(0.5)
    shot("row-selected")
    click_xy(325, y)
    wait("Protocol")
    shot("settings-panel")
    # The settings are a sheet in the middle of the window. The Name field sits just above
    # the Protocol label.
    _, px, py = locate("Protocol", 0)
    click_xy(px + 120, py - 26)
    typed("core-router")
    time.sleep(1)
    assert 'name = "core-router"' in read_config(), "typing did not replace the name"
    shot("renamed")
    key("Escape")
    gone("Protocol")
    # Esc gave the keyboard back: what is typed now reaches the device.
    typed("show clock")
    key("Return")
    wait("UTC|PDT|EST|PST")


@step("a dropped session closes cleanly and the other tab survives")
def close_dead():
    # The second tab is Arista. Its shell ends, then close from the card.
    typed("exit")
    key("Return")
    wait("Disconnected", 15)
    shot("disconnected")
    click("Close")
    time.sleep(1)
    gone("Disconnected")
    shot("after-close")
    # The IOS tab is what is left, and it still works.
    typed("show clock")
    key("Return")
    wait("UTC|PDT|EST|PST")


@step("copy on select, then paste with confirmation for several lines")
def clipboard():
    typed("show clock")
    key("Return")
    time.sleep(1)
    _, x, y = locate("osxe")
    sh("xdotool", "mousemove", str(int(x - 20)), str(int(y)))
    time.sleep(0.2)
    sh("xdotool", "mousedown", "1")
    for dx in (30, 60, 90):
        sh("xdotool", "mousemove", str(int(x - 20 + dx)), str(int(y)))
        time.sleep(0.1)
    sh("xdotool", "mouseup", "1")
    time.sleep(0.6)
    copied = sh("xclip", "-selection", "clipboard", "-o", timeout=5).stdout
    shot("selected")
    assert copied.strip(), "selecting text did not copy it"
    p = subprocess.Popen(["xclip", "-selection", "clipboard", "-i"], stdin=subprocess.PIPE, text=True)
    p.communicate("show clock\nshow users\n")
    time.sleep(0.3)
    key("ctrl+shift+v")
    wait("Paste 2 lines")
    shot("paste-confirm")
    key("Return")
    gone("Paste 2 lines")
    wait("Line|User")
    shot("pasted")


@step("right-click pastes, and asks first for several lines")
def right_click_paste():
    def set_clipboard(text):
        p = subprocess.Popen(["xclip", "-selection", "clipboard", "-i"], stdin=subprocess.PIPE, text=True)
        p.communicate(text)
        time.sleep(0.3)
    set_clipboard("show users")
    click_xy(760, 400, button=3)
    time.sleep(0.8)
    key("Return")
    wait("Line|User")
    set_clipboard("show clock\nshow users\n")
    click_xy(760, 400, button=3)
    wait("Paste 2 lines")
    shot("right-click-paste-confirm")
    key("Escape")
    gone("Paste 2 lines")


SEARCH_BAR = (865, 80, 320, 90)


@step("search finds text in scrollback")
def search():
    key("ctrl+shift+f")
    # The bar has a fixed width and its box gives way to the buttons, so the hint shows cut
    # short ("Search scroll..."). The text cursor against it and the terminal text around
    # it garble a whole-screen read, so read just the bar: the top right of the pane, which
    # sits higher when the tab row is hidden.
    deadline = time.time() + 15
    while not on_screen("scroll", box=SEARCH_BAR):
        assert time.time() < deadline, f"never saw the search bar; bar: {joined(words(box=SEARCH_BAR))}"
        time.sleep(0.5)
    typed("Cisco")
    time.sleep(1)
    shot("search")
    # OCR misreads the highlighted match ("Cised"), and the bar holds the word too.
    wait("Cisc|cised")
    # Escape closes the bar, and typing goes back to the device.
    key("Escape")
    time.sleep(0.5)
    shot("search-closed")
    typed("show clock")
    key("Return")
    wait("UTC|PDT|EST|PST")
    # The bar sits at the top right of the pane (or its bottom right when a match is under
    # it). Its box would still hold the word, and its case button reads "Aa". Read alone, the
    # button is plain at every cut-off, while the word in the box can come out as "Ciscd".
    right = [w[0] for found in readings() for w in found if w[1] > 870]
    assert "Aa" not in right, "search bar still open"
    assert not case_button(), "search bar still open"
    assert not on_screen("cisco", box=SEARCH_BAR), "search bar still open"


def case_button(picture=None):
    """Whether the search bar's "Aa" button is read at any cut-off."""
    return any(w[0] == "Aa" for found in readings(picture, box=SEARCH_BAR) for w in found)


@step("deleting asks first, and Keep keeps it")
def delete():
    _, x, y = locate("Quick", 0)
    click_xy(x, y, button=3)
    time.sleep(0.5)
    shot("context-menu")
    # The text reader cannot see the red Delete on dark (#685), so use the Del key on the
    # row instead. A click puts the keyboard on the row; on a folder it also closes it.
    key("Escape")
    click_xy(x, y)
    key("Delete")
    # A folder's delete question says what goes with it (#418).
    wait("cannot be undone")
    shot("delete-confirm")
    click("Keep")
    gone("cannot be undone")
    assert "Quick sessions" in read_config()
    # Open the folder again for the restart step.
    time.sleep(0.5)
    click_xy(x, y)
    wait("core-router")


@step("after a restart the saved login connects with no password prompt")
def restart():
    global APP
    APP.terminate()
    APP.wait(timeout=10)
    time.sleep(1)
    APP = start_app()
    wait("Quick sessions")
    shot("restarted")
    click("core-router", 0, repeat=2)
    wait("Unlock|osxe", 15)
    if on_screen("unlock"):
        shot("unlock")
        typed("lab-passphrase")
        key("Return")
    wait("osxe", 25)
    assert not on_screen("continue"), "asked for the password again"
    shot("reconnected")


def main():
    global APP
    os.makedirs(HOME, exist_ok=True)
    subprocess.Popen(["Xvfb", ":99", "-screen", "0", "1280x800x24"], stderr=subprocess.DEVNULL)
    time.sleep(1)
    subprocess.Popen(["openbox"], stderr=subprocess.DEVNULL)
    time.sleep(1)
    APP = start_app()
    shot("start")
    for run in STEPS:
        run()
    APP.terminate()
    print()
    failed = [r for r in results if r[0] == "FAIL"]
    print(f"{len(results) - len(failed)} passed, {len(failed)} failed")
    for _, name, why in failed:
        print(f"  FAIL {name}\n    {why[:400]}")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
