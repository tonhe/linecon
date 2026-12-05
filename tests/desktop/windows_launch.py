"""Starts linecon the way Explorer does, and checks that no console window shows (#462).

A launcher with no console of its own (pythonw) opens the program through the shell, the
same call Explorer makes on a double-click. Meanwhile this script watches every top-level
window the desktop shows, through a window event hook and by listing the windows every 10 ms,
until linecon's main window has been up for a second. Any other window that shows up fails
the check, whatever its class, so a Windows Terminal window counts as well as a console.

linecon.exe is a window program and linecon-cli.exe, next to it, is the console one. The
command line runs from bash in both: `--help` prints its text, and bash has the exit code, so
it waited for the program to finish. The window program does that only because bash reads its
output through a pipe, which is how scripts and the update check run it.

Usage: python windows_launch.py path\\to\\linecon.exe [screenshot.png]
Standard library only.
"""
import ctypes
import ctypes.wintypes as w
import os
import shutil
import subprocess
import sys
import tempfile
import time

import steps

MAIN_TITLE = "linecon0"
CONSOLE_CLASS = "ConsoleWindowClass"
EVENT_OBJECT_SHOW = 0x8002
WINEVENT_SKIPOWNPROCESS = 0x0002
OBJID_WINDOW = 0
GA_ROOT = 2
PM_REMOVE = 0x0001
QS_ALLINPUT = 0x04FF
PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
STILL_ACTIVE = 259

# Runs under pythonw.exe, so it has no console, like Explorer. Writes the new process id.
LAUNCHER = r"""
import ctypes, ctypes.wintypes as w, sys
class Info(ctypes.Structure):
    _fields_ = [("cbSize", w.DWORD), ("fMask", w.ULONG), ("hwnd", w.HWND),
                ("lpVerb", w.LPCWSTR), ("lpFile", w.LPCWSTR), ("lpParameters", w.LPCWSTR),
                ("lpDirectory", w.LPCWSTR), ("nShow", ctypes.c_int), ("hInstApp", w.HINSTANCE),
                ("lpIDList", ctypes.c_void_p), ("lpClass", w.LPCWSTR), ("hkeyClass", w.HKEY),
                ("dwHotKey", w.DWORD), ("hIconOrMonitor", w.HANDLE), ("hProcess", w.HANDLE)]
info = Info()
info.cbSize = ctypes.sizeof(Info)
info.fMask = 0x40  # SEE_MASK_NOCLOSEPROCESS, to learn the process id
info.lpVerb, info.lpFile, info.lpDirectory, info.nShow = "open", sys.argv[1], sys.argv[2], 1
ok = ctypes.windll.shell32.ShellExecuteExW(ctypes.byref(info))
kernel = ctypes.windll.kernel32
kernel.GetProcessId.argtypes = [w.HANDLE]
pid = kernel.GetProcessId(info.hProcess) if ok else 0
with open(sys.argv[3], "w") as out:
    out.write(str(pid) if pid else "error %d" % kernel.GetLastError())
"""

launched_pid = None


def win32():
    user = ctypes.WinDLL("user32", use_last_error=True)
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    user.EnumWindows.argtypes = [ctypes.c_void_p, w.LPARAM]
    user.IsWindow.argtypes = [w.HWND]
    user.IsWindowVisible.argtypes = [w.HWND]
    user.GetAncestor.argtypes = [w.HWND, w.UINT]
    user.GetAncestor.restype = w.HWND
    user.GetClassNameW.argtypes = [w.HWND, w.LPWSTR, ctypes.c_int]
    user.GetWindowTextW.argtypes = [w.HWND, w.LPWSTR, ctypes.c_int]
    user.GetWindowThreadProcessId.argtypes = [w.HWND, ctypes.POINTER(w.DWORD)]
    user.GetWindowRect.argtypes = [w.HWND, ctypes.POINTER(w.RECT)]
    user.SetWinEventHook.restype = w.HANDLE
    user.SetWinEventHook.argtypes = [w.DWORD, w.DWORD, w.HMODULE, ctypes.c_void_p, w.DWORD, w.DWORD, w.DWORD]
    user.UnhookWinEvent.argtypes = [w.HANDLE]
    user.PeekMessageW.argtypes = [ctypes.POINTER(w.MSG), w.HWND, w.UINT, w.UINT, w.UINT]
    user.DispatchMessageW.argtypes = [ctypes.POINTER(w.MSG)]
    user.MsgWaitForMultipleObjects.argtypes = [w.DWORD, ctypes.c_void_p, w.BOOL, w.DWORD, w.DWORD]
    kernel.OpenProcess.restype = w.HANDLE
    kernel.OpenProcess.argtypes = [w.DWORD, w.BOOL, w.DWORD]
    kernel.QueryFullProcessImageNameW.argtypes = [w.HANDLE, w.DWORD, w.LPWSTR, ctypes.POINTER(w.DWORD)]
    kernel.GetExitCodeProcess.argtypes = [w.HANDLE, ctypes.POINTER(w.DWORD)]
    kernel.CloseHandle.argtypes = [w.HANDLE]
    return user, kernel


def process_name(kernel, pid):
    handle = kernel.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
    if not handle:
        return "?"
    try:
        buffer, size = ctypes.create_unicode_buffer(1024), w.DWORD(1024)
        if kernel.QueryFullProcessImageNameW(handle, 0, buffer, ctypes.byref(size)):
            return os.path.basename(buffer.value)
        return "?"
    finally:
        kernel.CloseHandle(handle)


def running(kernel, pid):
    handle = kernel.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
    if not handle:
        return False
    try:
        code = w.DWORD()
        return bool(kernel.GetExitCodeProcess(handle, ctypes.byref(code))) and code.value == STILL_ACTIVE
    finally:
        kernel.CloseHandle(handle)


def describe(user, kernel, hwnd):
    """The window's class, title, owning process and size, read at once: a flash is brief."""
    name, title = ctypes.create_unicode_buffer(256), ctypes.create_unicode_buffer(256)
    user.GetClassNameW(hwnd, name, 256)
    user.GetWindowTextW(hwnd, title, 256)
    pid = w.DWORD()
    user.GetWindowThreadProcessId(hwnd, ctypes.byref(pid))
    rect = w.RECT()
    user.GetWindowRect(hwnd, ctypes.byref(rect))
    return {
        "class": name.value,
        "title": title.value,
        "pid": pid.value,
        "process": process_name(kernel, pid.value) if pid.value else "?",
        "area": max(0, rect.right - rect.left) * max(0, rect.bottom - rect.top),
        "exists": bool(user.IsWindow(hwnd)),
    }


def visible_windows(user):
    found = []
    callback = ctypes.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)(
        lambda hwnd, _: (user.IsWindowVisible(hwnd) and found.append(hwnd)) or True
    )
    user.EnumWindows(ctypes.cast(callback, ctypes.c_void_p), 0)
    return found


def is_main_window(seen, pid):
    return seen["pid"] == pid and seen["class"] != CONSOLE_CLASS and seen["title"].endswith(MAIN_TITLE)


def is_own_window(seen, pid):
    """A window the program draws itself, such as winit's hidden helper. A console the program
    gets reports the program's id too, so its class decides."""
    return seen["pid"] == pid and seen["class"] != CONSOLE_CLASS


def explorer_launch(exe, home, steps_):
    global launched_pid
    user, kernel = win32()
    pythonw = os.path.join(os.path.dirname(sys.executable), "pythonw.exe")
    if not os.path.exists(pythonw):
        raise steps.Unusable(f"no pythonw.exe next to {sys.executable}")

    shown = {}  # hwnd -> description, for every top-level window shown after the launch

    def on_show(_hook, _event, hwnd, id_object, id_child, _thread, _time):
        if hwnd and id_object == OBJID_WINDOW and id_child == 0 and user.GetAncestor(hwnd, GA_ROOT) == hwnd:
            shown.setdefault(hwnd, describe(user, kernel, hwnd))

    hook_proc = ctypes.WINFUNCTYPE(None, w.HANDLE, w.DWORD, w.HWND, w.LONG, w.LONG, w.DWORD, w.DWORD)(on_show)
    before = set(visible_windows(user))
    hook = user.SetWinEventHook(
        EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW, None, ctypes.cast(hook_proc, ctypes.c_void_p), 0, 0,
        WINEVENT_SKIPOWNPROCESS,
    )
    if not hook:
        raise steps.Unusable("could not watch for new windows (SetWinEventHook failed)")
    pid_file = os.path.join(home, "launched.pid")
    try:
        subprocess.Popen([pythonw, "-c", LAUNCHER, exe, home, pid_file])
        main_at = None
        deadline = time.monotonic() + 60
        message = w.MSG()
        while time.monotonic() < deadline:
            while user.PeekMessageW(ctypes.byref(message), None, 0, 0, PM_REMOVE):
                user.DispatchMessageW(ctypes.byref(message))
            for hwnd in visible_windows(user):
                if hwnd not in before:
                    shown.setdefault(hwnd, describe(user, kernel, hwnd))
            if launched_pid is None and os.path.exists(pid_file):
                text = open(pid_file).read().strip()
                if text.isdigit():
                    launched_pid = int(text)
                elif text:
                    raise steps.Failed(f"FAIL the shell starts the program: a process id / {text}")
            if launched_pid and main_at is None:
                if any(is_main_window(seen, launched_pid) for seen in shown.values()):
                    main_at = time.monotonic()
            if main_at is not None and time.monotonic() > main_at + 1:
                break
            user.MsgWaitForMultipleObjects(0, None, False, 10, QS_ALLINPUT)
        else:
            steps_.check("the main window opens", False, f"a window titled {MAIN_TITLE} (or ending in it)", "none within 60 s")
    finally:
        user.UnhookWinEvent(hook)
    steps_.check("the main window opens", True, f"a window titled {MAIN_TITLE} (or ending in it)", "")

    others = [
        seen for seen in shown.values()
        if not is_own_window(seen, launched_pid) and not (seen["exists"] and seen["area"] == 0)
    ]
    steps_.check(
        "no console window on an Explorer launch",
        not others,
        "no window but the main window",
        "; ".join(f"{s['class'] or '(gone)'} {s['title']!r} from {s['process']} (pid {s['pid']})" for s in others),
    )


def shell_help(exe, steps_):
    bash = shutil.which("bash")
    if not bash:
        raise steps.Unusable("no bash on PATH")
    out = subprocess.run(
        [bash, "-c", '"$0" --help; echo "exit=$?"', exe], capture_output=True, text=True, timeout=60
    )
    printed = out.stdout
    name = os.path.basename(exe)
    steps_.check(
        f"{name} --help prints its text in the shell",
        "usage:" in printed and "linecon --version" in printed,
        "the usage text",
        repr(printed[:200]),
    )
    steps_.check(
        f"the shell waits for {name} and gets its exit code",
        printed.rstrip().endswith("exit=0"),
        "exit=0 after the help text",
        repr(printed[-80:]),
    )


def subsystem(exe, steps_, name, wanted, label):
    """A console program is what makes shells wait for it; a window program gets no console."""
    data = open(exe, "rb").read(4096)
    pe = int.from_bytes(data[0x3C:0x40], "little")
    found = int.from_bytes(data[pe + 0x5C:pe + 0x5E], "little")
    steps_.check(name, found == wanted, f"subsystem {wanted} ({label})", f"subsystem {found}")


def run_once(binary, steps_):
    global launched_pid
    if sys.platform != "win32":
        raise steps.Unusable("this check runs on Windows only")
    # A portable copy, so the run starts with no settings and leaves none behind.
    home = tempfile.mkdtemp(prefix="linecon-launch-")
    exe = os.path.join(home, "linecon.exe")
    shutil.copy(binary, exe)
    cli = os.path.join(home, "linecon-cli.exe")
    shutil.copy(os.path.join(os.path.dirname(binary), "linecon-cli.exe"), cli)
    open(os.path.join(home, "linecon.portable"), "w").close()
    launched_pid = None
    try:
        subsystem(exe, steps_, "linecon.exe is a window program", 2, "window")
        subsystem(cli, steps_, "linecon-cli.exe is a console program", 3, "console")
        explorer_launch(exe, home, steps_)
        shell_help(cli, steps_)
        shell_help(exe, steps_)
    finally:
        if launched_pid:
            subprocess.run(["taskkill", "/F", "/T", "/PID", str(launched_pid)], capture_output=True)
            _, kernel = win32()
            for _ in range(100):
                if not running(kernel, launched_pid):
                    break
                time.sleep(0.1)
        for _ in range(20):
            shutil.rmtree(home, ignore_errors=True)
            if not os.path.exists(home):
                break
            time.sleep(0.25)
        run_once.home = home


def leftovers():
    left = []
    home = getattr(run_once, "home", None)
    if home and os.path.exists(home):
        left.append(f"folder {home}")
    if launched_pid and running(win32()[1], launched_pid):
        left.append(f"linecon process {launched_pid}")
    return left


if __name__ == "__main__":
    sys.exit(steps.main(run_once, leftovers))
