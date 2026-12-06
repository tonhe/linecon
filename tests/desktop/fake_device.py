"""A stand-in device for the desktop key tests: a TCP server that records every byte it gets."""
import socket
import threading
import time


class FakeDevice:
    def __init__(self, banner=b"test device ready\r\nrouter> ", on_fail=None):
        self.banner = banner
        self.on_fail = on_fail
        self.conn = None
        self.received = bytearray()
        self.lock = threading.Lock()
        self.connected = threading.Event()
        self.closed = threading.Event()
        self.results = []
        # Later connections to the same port, such as a split pane's: one Event each, set
        # when that connection closes. Only the first connection's bytes are recorded.
        self.others = []
        listener = socket.socket()
        listener.bind(("127.0.0.1", 0))
        listener.listen(1)
        self.port = listener.getsockname()[1]
        threading.Thread(target=self._serve, args=(listener,), daemon=True).start()

    def _serve(self, listener):
        conn, _ = listener.accept()
        self.connected.set()
        self.conn = conn
        threading.Thread(target=self._more, args=(listener,), daemon=True).start()
        if self.banner:
            conn.sendall(self.banner)
        while True:
            try:
                data = conn.recv(4096)
            except ConnectionResetError:
                # Windows reports a killed peer as a reset, not a clean close.
                data = b""
            if not data:
                self.closed.set()
                return
            with self.lock:
                self.received.extend(data)

    def _more(self, listener):
        while True:
            conn, _ = listener.accept()
            closed = threading.Event()
            self.others.append(closed)
            threading.Thread(target=self._drain, args=(conn, closed), daemon=True).start()

    def _drain(self, conn, closed):
        if self.banner:
            conn.sendall(self.banner)
        while True:
            try:
                data = conn.recv(4096)
            except ConnectionResetError:
                data = b""
            if not data:
                closed.set()
                return

    def send(self, data):
        """Sends bytes to the app, as if the device printed them."""
        self.conn.sendall(data)

    def take(self):
        with self.lock:
            data = bytes(self.received)
            self.received.clear()
        return data

    def record(self, name, ok, detail=""):
        print(f"{'PASS' if ok else 'FAIL'}  {name}{detail}", flush=True)
        self.results.append((name, ok))
        if not ok and self.on_fail:
            try:
                self.on_fail(name)
            except Exception as e:  # evidence only, never hides the failure
                print(f"note: no screenshot: {e}", flush=True)
        return ok

    def sent(self, press, wanted, settle=1.5):
        """Runs `press` and returns every byte the device got for it. Waits for at least as
        many bytes as `wanted` (or one, when nothing is wanted), then `settle` seconds more
        to catch anything extra."""
        self.take()
        press()
        deadline = time.time() + 8
        while time.time() < deadline:
            time.sleep(0.1)
            with self.lock:
                if len(self.received) >= max(len(wanted), 1):
                    break
        time.sleep(settle)
        return self.take()

    def check(self, name, press, wanted, settle=1.5):
        """Runs `press` and checks the device got exactly `wanted`, and nothing more."""
        got = self.sent(press, wanted, settle)
        ok = got == wanted
        return self.record(name, ok, f": sent {got!r}" + ("" if ok else f", wanted {wanted!r}"))

    def check_closed(self, name):
        return self.record(name, self.closed.wait(10))

    def report(self):
        failed = [n for n, ok in self.results if not ok]
        print(f"{len(self.results) - len(failed)} passed, {len(failed)} failed")
        return 1 if failed else 0
