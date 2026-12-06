"""A minimal MCP client for testing agent-compositor by hand or from scripts.

Example:

    from mcp_client import Client
    with Client() as c:
        wid = c.start_app("./chromium.sh")["id"]
        c.screenshot(wid, "shot.png")
        c.call("left_click", window_id=wid, coordinate=[100, 40])

`call` prints each call and its result. Compositor logs, including what the test
apps print, go to the file given as `log`.
"""

import base64
import json
import os
import subprocess
import time

HERE = os.path.dirname(os.path.abspath(__file__))
DEFAULT_BINARY = os.path.join(HERE, "..", "target", "debug", "agent-compositor")
TESSERA = os.path.join(HERE, "..", "target", "debug", "tessera")


def tessera(*args):
    """Runs the tessera CLI in this directory and returns the completed process
    (`stdout`, `stderr`, `returncode`), printing what it did."""
    r = subprocess.run(
        [TESSERA, *args],
        check=False,
        cwd=HERE,
        capture_output=True,
        text=True,
        timeout=60,
    )
    output = (r.stdout.strip() + " " + r.stderr.strip()).strip()
    print(f"tessera {' '.join(args)} -> {r.returncode} {output[:500]}")
    return r


class Client:
    def __init__(
        self, binary=DEFAULT_BINARY, log="compositor.log", quiet=False, args=()
    ):
        self.quiet = quiet
        self.log = open(log, "w")  # noqa: SIM115 (open while the compositor runs)
        self.process = subprocess.Popen(
            [binary, *args],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=self.log,
            text=True,
            cwd=HERE,
        )
        self.next_id = 0
        # The server's answer, with its instructions
        self.initialize = self.request(
            "initialize",
            {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "mcp_client.py", "version": "0"},
            },
        )
        self.send({"jsonrpc": "2.0", "method": "notifications/initialized"})

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.close()

    def close(self):
        """Disconnects, which stops the compositor."""
        self.process.stdin.close()
        self.process.wait(timeout=10)
        self.log.close()

    def send(self, message):
        self.process.stdin.write(json.dumps(message) + "\n")
        self.process.stdin.flush()

    def request(self, method, params):
        """Sends a JSON-RPC request and returns the whole response."""
        self.next_id += 1
        self.send(
            {"jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params}
        )
        while True:
            line = self.process.stdout.readline()
            if not line:
                raise EOFError("the compositor exited")
            message = json.loads(line)
            if message.get("id") == self.next_id:
                return message

    def tools(self):
        return self.request("tools/list", {})["result"]["tools"]

    def call(self, name, **arguments):
        """Calls a tool and returns its result. Raises on protocol errors."""
        response = self.request("tools/call", {"name": name, "arguments": arguments})
        if "error" in response:
            raise RuntimeError(f"{name}: {response['error']}")
        result = response["result"]
        if not self.quiet:
            parts = [
                c["text"] if c["type"] == "text" else f"<{c['type']}>"
                for c in result.get("content", [])
            ]
            status = "ERROR " if result.get("isError") else ""
            print(f"{name} {str(arguments)[:300]} -> {status}{' '.join(parts)[:500]}")
        return result

    def call_all(self, *calls):
        """Sends several (name, arguments) tool calls at once, so they run
        concurrently, and returns their results in order."""
        ids = []
        for name, arguments in calls:
            self.next_id += 1
            ids.append(self.next_id)
            params = {"name": name, "arguments": arguments}
            self.send(
                {
                    "jsonrpc": "2.0",
                    "id": self.next_id,
                    "method": "tools/call",
                    "params": params,
                }
            )
        results = {}
        while len(results) < len(ids):
            line = self.process.stdout.readline()
            if not line:
                raise EOFError("the compositor exited")
            message = json.loads(line)
            if message.get("id") in ids:
                if "error" in message:
                    raise RuntimeError(f"{message['error']}")
                results[message["id"]] = message["result"]
        return [results[i] for i in ids]

    def start_app(self, program, *args):
        """Starts an app and returns its first window, once it has drawn."""
        result = self.call("start_app", program=program, args=list(args))
        window = result.get("structuredContent", {}).get("window")
        if not window:
            raise RuntimeError(f"{program}: no window: {result}")
        return window

    def windows(self):
        response = self.request("tools/call", {"name": "list_windows", "arguments": {}})
        return response["result"]["structuredContent"]["windows"]

    def wait_for_window(self, predicate=lambda w: True, timeout=20):
        """Waits for a window that matches `predicate` and returns it."""
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            for window in self.windows():
                if predicate(window):
                    return window
            time.sleep(0.1)
        raise TimeoutError("no matching window")

    def screenshot(self, window_id, path):
        """Takes a screenshot and saves the image to `path`."""
        result = self.call("screenshot", window_id=window_id)
        save_image(result, path)
        return result


def save_image(result, path):
    """Saves the image in a tool result to `path`. Returns whether it had one."""
    for content in result.get("content", []):
        if content["type"] == "image":
            with open(path, "wb") as f:
                f.write(base64.b64decode(content["data"]))
            return True
    return False
