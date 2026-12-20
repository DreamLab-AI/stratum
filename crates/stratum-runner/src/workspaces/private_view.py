"""Disposable PTYs for the Rust test. Only query tmux metadata."""
import os
import pty
import subprocess
import sys
import tempfile
import time

fmt, *view = sys.argv[1:]
env = {"PATH": os.environ["PATH"], "TERM": "xterm-256color", "LC_ALL": "C.UTF-8"}


def query(*args):
    return subprocess.check_output(base + list(args), env=env, text=True)


def attach(*args):
    master, slave = pty.openpty()
    child = subprocess.Popen(base + list(args), env=env, stdin=slave, stdout=slave, stderr=slave)
    os.close(slave)
    clients.append((master, child))


def wait_clients(count):
    for _ in range(100):
        if len(query("list-clients").splitlines()) == count:
            return
        time.sleep(0.02)
    raise AssertionError("client count")


with tempfile.TemporaryDirectory() as temp:
    base = ["tmux", "-u", "-S", temp + "/tmux", "-f", "/dev/null"]
    clients = []
    try:
        query("new-session", "-d", "-s", "source", "-n", "first", "sleep", "20")
        query("new-window", "-d", "-t", "source", "-n", "Review #2", "sleep", "20")
        attach("attach-session", "-t", "=source")
        wait_clients(1)
        windows = ["list-windows", "-t", "=source", "-F", "#{window_id} #{window_active}"]
        before = query(*windows)
        attach(*view)
        wait_clients(2)
        assert query(*windows) == before
        assert query("list-windows", "-t", "=_stratum_test", "-F", "#{window_id}") == "@1\n"
        flags = query("list-clients", "-t", "_stratum_test", "-F", "#{client_flags}")
        assert "ignore-size" in flags and "active-pane" in flags
        master, child = clients.pop()
        os.close(master)
        child.wait(timeout=3)
        wait_clients(1)
        assert query("list-sessions", "-F", "#{session_name}") == "source\n"
        assert query(*windows) == before
        print(query("list-windows", "-t", "=source", "-F", fmt), end="")
    finally:
        subprocess.run(base + ["kill-server"], env=env, check=False)
        for master, child in clients:
            os.close(master)
            child.wait(timeout=3)
