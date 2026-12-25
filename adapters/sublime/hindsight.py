# Hindsight's plugin for Sublime Text 4: counts your hand coding. `hindsight-daemon connect`
# writes it to `Packages/Hindsight/`, and `disconnect` removes it.
#
# It tells the Hindsight daemon about each change to an open file, over the Language Server
# Protocol, and the daemon keeps only counts. Plain syntax: without a `.python-version`, Sublime
# Text runs a package's plugins on Python 3.3.

import json
import os
import queue
import subprocess
import threading
import urllib.request

import sublime
import sublime_plugin

# `hindsight-daemon connect` puts the daemon's full path here.
DAEMON = "hindsight-daemon"


class Daemon:
    """The daemon's language server, started with the first file and fed from one thread."""

    def __init__(self):
        self.messages = queue.Queue()
        self.docs = {}
        self.started = False

    def notify(self, method, params):
        if not self.started:
            self.started = True
            threading.Thread(target=self.run, name="hindsight", daemon=True).start()
        self.messages.put({"jsonrpc": "2.0", "method": method, "params": params})

    def run(self):
        flags = 0x08000000 if os.name == "nt" else 0  # CREATE_NO_WINDOW
        try:
            process = subprocess.Popen(
                [DAEMON, "lsp"],
                stdin=subprocess.PIPE,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                creationflags=flags,
            )
            write(
                process,
                {
                    "jsonrpc": "2.0",
                    "id": 0,
                    "method": "initialize",
                    "params": {
                        "processId": os.getpid(),
                        "clientInfo": {"name": "Sublime Text"},
                        "rootUri": None,
                        "capabilities": {},
                    },
                },
            )
            while True:
                message = self.messages.get()
                if message is None:
                    break
                write(process, message)
            process.stdin.close()
            process.wait(3)
        except (OSError, ValueError, subprocess.TimeoutExpired):
            pass  # The daemon is missing or gone. Never disturb the editor over it.

    def open(self, view):
        path = view.file_name()
        if not path or view.buffer_id() in self.docs or view.is_loading():
            return
        if "/.git/" in path.replace("\\", "/"):
            return
        uri = "file:" + urllib.request.pathname2url(path)
        if not uri.startswith("file:///"):
            uri = "file://" + uri[len("file:") :]
        self.docs[view.buffer_id()] = uri
        text = view.substr(sublime.Region(0, view.size()))
        document = {"uri": uri, "languageId": "", "version": 0, "text": text}
        self.notify("textDocument/didOpen", {"textDocument": document})

    def close(self, buffer_id):
        uri = self.docs.pop(buffer_id, None)
        if uri:
            self.notify("textDocument/didClose", {"textDocument": {"uri": uri}})


def write(process, message):
    body = json.dumps(message).encode("utf-8")
    process.stdin.write(b"Content-Length: " + str(len(body)).encode("ascii") + b"\r\n\r\n" + body)
    process.stdin.flush()


daemon = Daemon()


def plugin_loaded():
    for window in sublime.windows():
        for view in window.views():
            daemon.open(view)


def plugin_unloaded():
    daemon.messages.put(None)


def position(p):
    return {"line": p.row, "character": p.col_utf16}


class HindsightChanges(sublime_plugin.TextChangeListener):
    def on_text_changed(self, changes):
        uri = daemon.docs.get(self.buffer.buffer_id)
        if not uri:
            return
        daemon.notify(
            "textDocument/didChange",
            {
                "textDocument": {"uri": uri, "version": 0},
                "contentChanges": [
                    {"range": {"start": position(c.a), "end": position(c.b)}, "text": c.str}
                    for c in changes
                ],
            },
        )


class HindsightFiles(sublime_plugin.EventListener):
    def on_load(self, view):
        daemon.open(view)

    def on_activated(self, view):
        daemon.open(view)

    def on_post_save(self, view):
        # A file saved for the first time, or under a new name.
        uri = daemon.docs.get(view.buffer_id())
        if uri:
            daemon.notify("textDocument/didSave", {"textDocument": {"uri": uri}})
        daemon.open(view)

    def reopen(self, view):
        # Read again from disk: the text the daemon knows is no longer what's there.
        daemon.close(view.buffer_id())
        daemon.open(view)

    on_reload = reopen
    on_revert = reopen

    def on_close(self, view):
        buffer = view.buffer()
        if buffer is None or not buffer.views():
            daemon.close(view.buffer_id())

    def on_exit(self):
        daemon.messages.put(None)
