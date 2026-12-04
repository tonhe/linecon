"""An unprivileged OpenSSH server on a local port, with a throwaway host key and login.

Everything lives in one temp folder that is removed on exit. The login is made for the run:
a key pair, and a one-run random password that exists only in this process and that folder.
Nothing here is a real secret.
"""
import os
import secrets
import shutil
import socket
import subprocess
import sys
import tempfile
import time


def free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    return port


def find(name):
    for d in (r"C:\Windows\System32\OpenSSH", "/usr/sbin", "/usr/bin"):
        for ext in ("", ".exe"):
            p = os.path.join(d, name + ext)
            if os.path.exists(p):
                return p
    return shutil.which(name)


class LocalSshd:
    def __init__(self):
        self.dir = tempfile.mkdtemp(prefix="linecon-sshd-")
        self.port = free_port()
        self.password = secrets.token_urlsafe(12) + "aA1!"
        self.proc = None
        self.log = os.path.join(self.dir, "sshd.log")

    def start(self):
        sshd, keygen = find("sshd"), find("ssh-keygen")
        if not sshd or not keygen:
            raise RuntimeError("no sshd or ssh-keygen on this machine")
        host = os.path.join(self.dir, "hostkey")
        subprocess.run([keygen, "-q", "-t", "ed25519", "-N", "", "-f", host], check=True)
        config = os.path.join(self.dir, "sshd_config")
        with open(config, "w") as f:
            f.write(
                f"Port {self.port}\nListenAddress 127.0.0.1\nHostKey {host}\n"
                f"PidFile {os.path.join(self.dir, 'sshd.pid')}\n"
                "PasswordAuthentication yes\nPubkeyAuthentication no\nUsePAM no\n"
                "StrictModes no\nLogLevel DEBUG1\n"
            )
        self.proc = subprocess.Popen(
            [sshd, "-D", "-e", "-f", config], stderr=open(self.log, "w"), stdout=subprocess.DEVNULL
        )
        deadline = time.time() + 15
        while time.time() < deadline:
            if self.proc.poll() is not None:
                raise RuntimeError("sshd exited: " + self.output())
            try:
                socket.create_connection(("127.0.0.1", self.port), 1).close()
                return
            except OSError:
                time.sleep(0.3)
        raise RuntimeError("sshd never listened: " + self.output())

    def output(self):
        try:
            return open(self.log).read()[-2000:]
        except OSError:
            return ""

    def stop(self):
        if self.proc and self.proc.poll() is None:
            self.proc.kill()
            self.proc.wait()
        shutil.rmtree(self.dir, ignore_errors=True)


if __name__ == "__main__":
    s = LocalSshd()
    try:
        s.start()
        print("sshd ok on port", s.port)
    except Exception as e:
        print("sshd failed:", e)
        sys.exit(1)
    finally:
        s.stop()
