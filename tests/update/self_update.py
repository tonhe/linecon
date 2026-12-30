#!/usr/bin/env python3
"""A real self-update between two locally built versions of linecon.

Builds an old (0.0.1-alpha.1) and a new (0.1.0) test build, so the update is from an alpha to a
stable release. The update-alpha case also builds 0.0.1-alpha.2, for an update from one alpha to
the next. Packages the new one under the release file names, signs its manifest with a key made for this run, serves it from
127.0.0.1, and has the old program update itself and start again as the new one. It also checks
that a wrong key, a changed download and a new build that will not start are refused, with the
old program left as it was.

Nothing is published and no real release, key or secret is used. Only programs built with the
`update-test-feed` feature read the test feed and key.

The window cases (window-accept, window-skip, window-later) run the old build in its real
window and have a driver click the update strip: Update, Restart now, Skip this version, Later.
They run by default on Windows and macOS, where the driver is tests/desktop/windows_update.py or
tests/desktop/mac_update.py. On Linux give a driver with --window-driver. A driver is run as `DRIVER KIND INSTALL PROGRAM PIDS` (KIND is
accept, skip or later), with the test feed in its environment, prints PASS and FAIL lines, and
exits 0 when every check passed.

usage: python3 tests/update/self_update.py [--case NAME]... [--keep] [--skip-build OLD NEW]
                                 [--versions OLD NEW]
                                           [--window-driver SCRIPT]

Prints one summary line, and the failing case's reports on failure. Exits 0 when every case
passed, 1 otherwise.
"""

import argparse
import hashlib
import io
import json
import os
import platform
import shutil
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
OLD = "0.0.1-alpha.1"
NEW = "0.1.0"
NEXT_ALPHA = "0.0.1-alpha.2"
TARGET = ROOT / os.environ.get("CARGO_TARGET_DIR", "target")
MARKER = "(update-test-feed)"
UPDATE_WAIT = 300
START_WAIT = 180
EXIT_WAIT = 30
WINDOWS = sys.platform == "win32"
MACOS = sys.platform == "darwin"
BASE_CASES = ["update", "update-alpha", "update-pair", "update-window-only", "wrong-key", "bad-hash", "fails-trial"]
WINDOWS_ONLY = {"update-pair", "update-window-only"}
WINDOW_CASES = {"window-accept": "accept", "window-skip": "skip", "window-later": "later"}
WINDOW_WAIT = 600
ALL_CASES = BASE_CASES + list(WINDOW_CASES)


class Failed(Exception):
    """A case failed at `step`, for `reason`."""

    def __init__(self, step, reason, reports=""):
        super().__init__(reason)
        self.step = step
        self.reason = reason
        self.reports = reports


def platform_name():
    arch = {"x86_64": "x64", "amd64": "x64", "aarch64": "arm64", "arm64": "arm64"}.get(
        platform.machine().lower()
    )
    os_name = "windows" if WINDOWS else "macos" if MACOS else "linux"
    if arch is None:
        raise Failed("build", f"no updates are built for {platform.machine()}")
    return os_name, arch


def program_names():
    """The programs one build makes: the window program, and on Windows the console one."""
    return ["linecon.exe", "linecon-cli.exe"] if WINDOWS else ["linecon"]


def sha256(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def run(command, step, env=None, cwd=ROOT, timeout=None):
    """Runs a command to completion; any failure fails `step` with the end of its output."""
    try:
        result = subprocess.run(
            command,
            cwd=cwd,
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            timeout=timeout,
        )
    except (OSError, subprocess.TimeoutExpired) as e:
        raise Failed(step, f"{command[0]}: {e}")
    text = result.stdout.decode(errors="replace")
    if result.returncode != 0:
        tail = " | ".join(text.strip().splitlines()[-5:])
        raise Failed(step, f"{' '.join(map(str, command))} exited {result.returncode}: {tail}")
    return text


# Build


def build(version, dest):
    """A release test build of `version`, copied out of target/release into `dest`."""
    env = dict(os.environ, LINECON_RELEASE=f"v{version}")
    run(
        ["cargo", "build", "--release", "--locked", "-p", "linecon", "--features", "update-test-feed"],
        "build",
        env=env,
    )
    dest.mkdir(parents=True)
    for name in program_names():
        shutil.copy2(TARGET / "release" / name, dest / name)
    check_build(dest, version)


def check_build(folder, version):
    for name in program_names():
        program = folder / name
        if not program.is_file():
            raise Failed("build", f"{program} is missing")
        text = run([str(program), "--version"], "build", timeout=120)
        if version not in text.split() or MARKER not in text:
            raise Failed("build", f"{program} --version says {text.strip()!r}, not {version} {MARKER}")


# Keys and signing


def tools():
    """The environment for the signing script: OpenSSL that signs ed25519, and a SHA-256 tool."""
    env = dict(os.environ)
    if MACOS:
        # The system openssl is LibreSSL, which cannot sign a raw ed25519 message.
        try:
            prefix = subprocess.run(
                ["brew", "--prefix", "openssl@3"], capture_output=True, text=True, check=True
            ).stdout.strip()
            env["PATH"] = f"{prefix}/bin{os.pathsep}{env['PATH']}"
        except (OSError, subprocess.CalledProcessError):
            pass
    if not shutil.which("openssl", path=env["PATH"]):
        raise Failed("sign", "openssl is not installed")
    if not (shutil.which("sha256sum", path=env["PATH"]) or shutil.which("shasum", path=env["PATH"])):
        raise Failed("sign", "neither sha256sum nor shasum is installed")
    return env


def make_key(folder, name, env):
    """A throwaway ed25519 key: its PEM text, and the public key as 64 hex characters."""
    pem = folder / f"{name}.pem"
    run(["openssl", "genpkey", "-algorithm", "ed25519", "-out", str(pem)], "sign", env=env)
    os.chmod(pem, 0o600)
    der = folder / f"{name}.pub.der"
    run(["openssl", "pkey", "-in", str(pem), "-pubout", "-outform", "DER", "-out", str(der)], "sign", env=env)
    public = der.read_bytes()[-32:]
    if len(public) != 32:
        raise Failed("sign", "could not read the public key")
    # Proves this OpenSSL signs a raw message with ed25519, as the signing script does.
    probe = folder / f"{name}.probe"
    probe.write_bytes(b"probe")
    run(
        ["openssl", "pkeyutl", "-sign", "-rawin", "-inkey", str(pem), "-in", str(probe), "-out", str(probe) + ".sig"],
        "sign",
        env=env,
    )
    return pem.read_text(), public.hex()


def package(programs, dest):
    """`programs` under the release file names (contracts/local-release.md)."""
    os_name, arch = platform_name()
    dest.mkdir(parents=True)
    if WINDOWS:
        shutil.copy2(programs / "linecon.exe", dest / f"linecon-windows-{arch}.exe")
        shutil.copy2(programs / "linecon-cli.exe", dest / f"linecon-windows-{arch}-cli.exe")
        return
    name = f"linecon-linux-{arch}.tar.gz" if os_name == "linux" else f"linecon-macos-{arch}-cli.tar.gz"
    with tarfile.open(dest / name, "w:gz") as archive:
        info = archive.gettarinfo(str(programs / "linecon"), arcname="linecon")
        info.mode = 0o755
        info.uid = info.gid = 0
        info.uname = info.gname = ""
        with open(programs / "linecon", "rb") as data:
            archive.addfile(info, data)


def sign(dist, pem, env, version):
    """The real signing script, with the key in that one child's environment only."""
    child = dict(env, UPDATE_SIGNING_KEY=pem)
    run(["sh", "packaging/sign-update.sh", str(dist), f"v{version}", "no"], "sign", env=child)
    for name in ("linecon-update.txt", "linecon-update.sig"):
        if not (dist / name).is_file():
            raise Failed("sign", f"the signing script wrote no {name}")


# Server


class Releases:
    """What the server holds: per case, file bytes by name, and every path asked for."""

    def __init__(self):
        self.cases = {}
        self.versions = {}
        self.requests = []
        self.lock = threading.Lock()

    def add(self, case, dist, version=None):
        self.versions[case] = version or NEW
        self.cases[case] = {p.name: p.read_bytes() for p in sorted(dist.iterdir())}

    def strays(self, case):
        """Paths asked for that this case does not serve."""
        prefix = f"/{case}/"
        with self.lock:
            asked = [p for p in self.requests if p.startswith(prefix)]
        files = {f"{prefix}files/{name}" for name in self.cases.get(case, {})}
        return [p for p in asked if p != f"{prefix}releases" and p not in files]


def serve(releases):
    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            path = self.path.split("?", 1)[0]
            parts = path.strip("/").split("/")
            if len(parts) == 2 and parts[0] == "_count":
                # How many times a case's release list was asked for, for the window drivers.
                with releases.lock:
                    asked = sum(1 for p in releases.requests if p == f"/{parts[1]}/releases")
                body = str(asked).encode()
                self.send_response(200)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
                return
            with releases.lock:
                releases.requests.append(path)
            files = releases.cases.get(parts[0]) if parts else None
            body = None
            if files is not None and parts[1:] == ["releases"]:
                base = f"http://127.0.0.1:{self.server.server_port}/{parts[0]}/files"
                body = json.dumps(
                    [
                        {
                            "draft": False,
                            "prerelease": "-" in releases.versions[parts[0]],
                            "html_url": f"https://github.com/tonhe/linecon/releases/tag/v{releases.versions[parts[0]]}",
                            "assets": [
                                {"name": name, "browser_download_url": f"{base}/{name}"}
                                for name in files
                            ],
                        }
                    ]
                ).encode()
                kind = "application/json"
            elif files is not None and len(parts) == 3 and parts[1] == "files" and parts[2] in files:
                body = files[parts[2]]
                kind = "application/octet-stream"
            if body is None:
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header("Content-Type", kind)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *args):
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


# Processes


def alive(pid):
    if WINDOWS:
        import ctypes

        kernel = ctypes.windll.kernel32
        handle = kernel.OpenProcess(0x00100000, False, pid)  # SYNCHRONIZE
        if not handle:
            return False
        try:
            return kernel.WaitForSingleObject(handle, 0) == 0x102  # WAIT_TIMEOUT
        finally:
            kernel.CloseHandle(handle)
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    stat = Path(f"/proc/{pid}/stat")
    try:
        # A finished process not yet reaped by its new parent.
        return stat.read_text().rsplit(")", 1)[1].split()[0] != "Z"
    except (OSError, IndexError):
        return True


def kill(pid):
    try:
        if WINDOWS:
            subprocess.run(["taskkill", "/F", "/PID", str(pid)], capture_output=True)
        else:
            os.kill(pid, 9)
    except OSError:
        pass


def wait_for(test, seconds):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if test():
            return True
        time.sleep(0.2)
    return test()


# Cases


class Case:
    def __init__(self, name, scratch, server, releases, key_a, started):
        self.name = name
        self.folder = scratch / name
        self.install = self.folder / "install"
        self.server = server
        self.releases = releases
        self.key_a = key_a
        self.started = started
        self.update_report = self.folder / "update-report.txt"
        self.start_report = self.folder / "start-report.txt"

    def reports(self):
        out = []
        for path in (self.update_report, self.start_report, self.folder / "window-driver.txt"):
            if path.exists():
                out.append(f"{path.name}:")
                out.extend(f"  {line}" for line in path.read_text(errors="replace").splitlines())
        return "\n".join(out)

    def fail(self, step, reason):
        raise Failed(step, reason, self.reports())

    def set_up(self, programs, names):
        self.install.mkdir(parents=True)
        for name in names:
            shutil.copy2(programs / name, self.install / name)
        return {name: sha256(self.install / name) for name in names}

    def run_window(self, kind, driver, program):
        """The window driver for `kind`, against the old program set up in the install folder."""
        pids = self.folder / "window-pids.txt"
        env = dict(os.environ)
        env.update(
            LINECON_TEST_UPDATE_FEED=f"http://127.0.0.1:{self.server.server_port}/{self.name}/releases",
            LINECON_TEST_UPDATE_KEY=self.key_a,
            LINECON_FEED_COUNT_URL=f"http://127.0.0.1:{self.server.server_port}/_count/{self.name}",
            NO_PROXY="127.0.0.1",
            no_proxy="127.0.0.1",
        )
        command = [sys.executable, str(driver), kind, str(self.install), program, str(pids)]
        with open(self.folder / "window-driver.txt", "wb") as output:
            child = subprocess.Popen(
                command, cwd=self.folder, env=env, stdin=subprocess.DEVNULL,
                stdout=output, stderr=subprocess.STDOUT,
            )
            self.started.append(child.pid)
            try:
                code = child.wait(timeout=WINDOW_WAIT)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait()
                code = None
        if pids.exists():
            self.started.extend(int(p) for p in pids.read_text().split() if p.isdigit())
        if code is None:
            self.fail("window", f"the window driver did not finish within {WINDOW_WAIT} s")
        if code != 0:
            self.fail("window", f"the window driver exited {code}")

    def run_update(self, program):
        env = dict(os.environ)
        env.update(
            LINECON_TEST_UPDATE_FEED=f"http://127.0.0.1:{self.server.server_port}/{self.name}/releases",
            LINECON_TEST_UPDATE_KEY=self.key_a,
            LINECON_TEST_START_REPORT=str(self.start_report),
            NO_PROXY="127.0.0.1",
            no_proxy="127.0.0.1",
        )
        with open(self.folder / "update-output.txt", "wb") as output:
            child = subprocess.Popen(
                [str(self.install / program), "--test-update", str(self.update_report)],
                cwd=self.folder,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=output,
                stderr=subprocess.STDOUT,
            )
            self.started.append(child.pid)
            try:
                code = child.wait(timeout=UPDATE_WAIT)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait()
                self.fail("check", f"--test-update did not finish within {UPDATE_WAIT} s")
        if code == 2 or not self.update_report.exists():
            self.fail("check", f"--test-update exited {code} without a report")
        return code, self.update_report.read_text().splitlines()

    def no_leftovers(self, names, step):
        for name in names:
            for suffix in (".new", ".old"):
                if (self.install / (name + suffix)).exists():
                    self.fail(step, f"{name}{suffix} was left in the install folder")

    def no_strays(self):
        strays = self.releases.strays(self.name)
        if strays:
            self.fail("serve", f"the program asked for {', '.join(strays)}")


def failing_step(line):
    """The step a report's last line names."""
    if line.startswith("check"):
        return "check"
    if line.startswith("install error"):
        if "signed checksum" in line:
            return "verify"
        if "could not read" in line or "download" in line:
            return "download"
        return "swap"
    if line.startswith("restart"):
        return "restart"
    return "check"


def updates(case, old, new, start, names, version):
    """Starts `start` from the old programs `names`; each must become the `version` build."""
    case.set_up(old, names)
    code, lines = case.run_update(start)
    if code != 0 or lines[-1:] != ["restart ok"]:
        case.fail(failing_step(lines[-1] if lines else ""), f"--test-update exited {code}")
    expected = [f"started {OLD} {case.install / start}", f"check offered {version}", "install ok", "restart ok"]
    if lines != expected:
        case.fail("check", f"the update report was {lines}, not {expected}")
    if not wait_for(case.start_report.exists, START_WAIT):
        case.fail("restart", f"the restarted program wrote no start report within {START_WAIT} s")
    # Written by another process: give it a moment to finish the file.
    wait_for(lambda: case.start_report.read_text().endswith("\n") and "companion-old-left" in case.start_report.read_text(), 5)
    report = dict(
        line.split(" ", 1) for line in case.start_report.read_text().splitlines() if " " in line
    )
    pid = int(report.get("pid", "0"))
    if pid:
        case.started.append(pid)
    # The files first: a program that was never swapped also restarts as the old version.
    for name in names:
        if sha256(case.install / name) != sha256(new / name):
            case.fail("swap", f"{name} is not the new build")
    if report.get("version") != version:
        case.fail("restart", f"the restarted program is version {report.get('version')}, not {version}")
    if Path(report.get("path", "")).resolve() != (case.install / start).resolve():
        case.fail("restart", f"the restarted program is {report.get('path')}, not {case.install / start}")
    if report.get("old-left") != "no":
        case.fail("cleanup", f"the restarted program found {start}.old still there")
    companion = "no" if len(names) == 2 else "none"
    if report.get("companion-old-left") != companion:
        case.fail("cleanup", f"companion-old-left is {report.get('companion-old-left')}, not {companion}")
    if pid and not wait_for(lambda: not alive(pid), EXIT_WAIT):
        case.fail("restart", f"the restarted program (pid {pid}) was still running after {EXIT_WAIT} s")
    if WINDOWS and names == ["linecon.exe"] and (case.install / "linecon-cli.exe").exists():
        case.fail("swap", "the update created linecon-cli.exe where there was none")
    case.no_leftovers(["linecon.exe", "linecon-cli.exe"] if WINDOWS else names, "cleanup")
    case.no_strays()


def window_install(case, old, program):
    """The old program in a portable folder that already checks for updates at start."""
    case.set_up(old, [program])
    (case.install / "linecon.portable").write_text("")
    data = case.install / "linecon-data"
    data.mkdir()
    (data / "config.toml").write_text("update_checks = true\n")


def window_case(case, kind, old, new, driver, program):
    """`kind` is accept, skip or later: what a driver does with the offer in the real window."""
    window_install(case, old, program)
    case.run_window(kind, driver, program)
    # The files decide: a program the driver watched restart may never have been swapped.
    want = old if kind == "skip" else new
    if sha256(case.install / program) != sha256(want / program):
        case.fail("swap", f"{program} is not the {'old' if kind == 'skip' else 'new'} build")
    case.no_leftovers([program], "cleanup")
    case.no_strays()


def refused(case, old, guard, line, message):
    """The update must stop with `line` error `message`, and leave the old program as it was.
    Any failure names `guard`, the step that should have refused."""
    names = program_names()
    before = case.set_up(old, names)
    start = names[0]
    code, lines = case.run_update(start)
    last = lines[-1] if lines else ""
    if code != 1 or not last.startswith(f"{line} error") or message not in last:
        case.fail(guard, f"expected '{line} error ... {message}', got {last!r} (exit {code})")
    if case.start_report.exists():
        case.fail(guard, "a refused update still restarted the program")
    for name in names:
        if sha256(case.install / name) != before[name]:
            case.fail(guard, f"a refused update changed {name}")
    case.no_leftovers(names, guard)
    case.no_strays()


# Run


def main():
    global OLD, NEW
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--case", action="append", choices=ALL_CASES, help="run only this case")
    parser.add_argument("--window-driver", help="the script that clicks the update strip")
    parser.add_argument("--keep", action="store_true", help="keep the scratch folder")
    parser.add_argument("--skip-build", nargs=2, metavar=("OLD", "NEW"), help="use these builds")
    parser.add_argument("--versions", nargs=2, metavar=("OLD", "NEW"), help="update from and to these")
    args = parser.parse_args()
    if args.versions:
        OLD, NEW = args.versions

    os_name, arch = "?", "?"
    started = []
    server = None
    scratch = Path(tempfile.mkdtemp(prefix="linecon-self-update-"))
    current = "setup"
    passed = 0
    try:
        os_name, arch = platform_name()
        default_driver = "windows_update.py" if WINDOWS else "mac_update.py"
        driver = Path(args.window_driver or ROOT / "tests" / "desktop" / default_driver).resolve()
        if args.case:
            wanted = args.case
        else:
            wanted = BASE_CASES + (list(WINDOW_CASES) if WINDOWS or MACOS else [])
            if args.versions:
                wanted = [c for c in wanted if c != "update-alpha"]
        wanted = [c for c in wanted if WINDOWS or c not in WINDOWS_ONLY]
        if any(c in WINDOW_CASES for c in wanted) and not driver.is_file():
            raise Failed("setup", f"the window driver {driver} does not exist")
        if args.skip_build:
            old, new = (Path(p).resolve() for p in args.skip_build)
            check_build(old, OLD)
            check_build(new, NEW)
        else:
            old, new = scratch / "build" / "old", scratch / "build" / "new"
            build(OLD, old)
            build(NEW, new)
        if "update-alpha" in wanted:
            next_alpha = scratch / "build" / "next-alpha"
            build(NEXT_ALPHA, next_alpha)

        env = tools()
        keys = scratch / "keys"
        keys.mkdir(mode=0o700)
        pem_a, public_a = make_key(keys, "a", env)
        pem_b, _ = make_key(keys, "b", env)

        releases = Releases()
        for name in wanted:
            dist = scratch / "dist" / name
            version = NEXT_ALPHA if name == "update-alpha" else NEW
            if name == "fails-trial":
                # The old build's own programs, named as the new version.
                package(old, dist)
            else:
                package(next_alpha if name == "update-alpha" else new, dist)
            sign(dist, pem_b if name == "wrong-key" else pem_a, env, version)
            if name == "bad-hash":
                for asset in dist.iterdir():
                    if not asset.name.startswith("linecon-update."):
                        data = bytearray(asset.read_bytes())
                        data[len(data) // 2] ^= 0xFF
                        asset.write_bytes(bytes(data))
            releases.add(name, dist, version)
        server = serve(releases)

        for name in wanted:
            current = name
            case = Case(name, scratch, server, releases, public_a, started)
            case.folder.mkdir(parents=True)
            if name in WINDOW_CASES:
                window_case(case, WINDOW_CASES[name], old, new, driver, program_names()[0] if not WINDOWS else "linecon.exe")
            elif name == "update":
                updates(case, old, new, program_names()[0], program_names(), NEW)
            elif name == "update-alpha":
                updates(case, old, next_alpha, program_names()[0], program_names(), NEXT_ALPHA)
            elif name == "update-pair":
                updates(case, old, new, "linecon-cli.exe", ["linecon-cli.exe", "linecon.exe"], NEW)
            elif name == "update-window-only":
                updates(case, old, new, "linecon.exe", ["linecon.exe"], NEW)
            elif name == "wrong-key":
                refused(case, old, "verify", "check", "the update signature is not valid")
            elif name == "bad-hash":
                refused(case, old, "verify", "install", "does not match its signed checksum")
            elif name == "fails-trial":
                refused(case, old, "swap", "install", "did not start properly")
            passed += 1
        print(f"self-update {os_name}-{arch}: {passed} of {len(wanted)} cases passed")
        return 0
    except Failed as e:
        print(f"self-update {os_name}-{arch}: FAILED at {e.step} in {current}: {e.reason}")
        if e.reports:
            print(e.reports)
        return 1
    finally:
        if server is not None:
            server.shutdown()
            server.server_close()
        for pid in started:
            if alive(pid):
                kill(pid)
        shutil.rmtree(scratch / "keys", ignore_errors=True)
        if args.keep:
            print(f"kept {scratch}")
        else:
            shutil.rmtree(scratch, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
