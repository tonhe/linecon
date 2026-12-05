#!/usr/bin/env python3
"""Servers for timing several windows by hand on a real machine. See README.md.

Port 7700 only echoes what it gets. Ports 7701 to 7705 echo too, and also send a numbered
line every 5 ms while streaming is on. Press Enter to pause or resume the streams, Ctrl+C
to stop. Only the Python standard library is needed, so it runs on Windows, macOS and Linux.
"""

import socket
import sys
import threading
import time

FIRST = int(sys.argv[1]) if len(sys.argv) > 1 else 7700
BUSY = 5
streaming = threading.Event()
streaming.set()


def serve(port, busy):
    listener = socket.socket()
    listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    listener.bind(("127.0.0.1", port))
    listener.listen()

    def client(conn):
        conn.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        lock = threading.Lock()
        if busy:
            def stream():
                n = 0
                try:
                    while True:
                        streaming.wait()
                        n += 1
                        with lock:
                            conn.sendall(f"busy {port} line {n} {'.' * 60}\r\n".encode())
                        time.sleep(0.005)
                except OSError:
                    pass
            threading.Thread(target=stream, daemon=True).start()
        try:
            while data := conn.recv(4096):
                with lock:
                    conn.sendall(data.replace(b"\r", b"\r\n"))
        except OSError:
            pass

    def accept():
        while True:
            conn, _ = listener.accept()
            threading.Thread(target=client, args=(conn,), daemon=True).start()

    threading.Thread(target=accept, daemon=True).start()


def main():
    serve(FIRST, busy=False)
    for n in range(1, BUSY + 1):
        serve(FIRST + n, busy=True)
    print(f"quiet: raw://127.0.0.1:{FIRST}")
    print(f"busy:  raw://127.0.0.1:{FIRST + 1} to {FIRST + BUSY}")
    print("Enter pauses or resumes the busy ones. Ctrl+C stops.")
    try:
        while True:
            sys.stdin.readline()
            if streaming.is_set():
                streaming.clear()
                print("paused")
            else:
                streaming.set()
                print("streaming")
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()
