"""Drives both test apps through the MCP server and checks what they received.

Run from anywhere, after `cargo build` (see README.md); it builds gtk-test-app when the
binary is missing or older than its source:

    python3 testing/smoke_test.py [TEST]...

with tests start_app, gtk, chromium, preview, windows, notes, batch, clipboard,
scale, cli and cli_chromium (all by default).

Coordinates are hard-coded for the test apps' layouts; if a check fails, look at the
screenshots this saves in the current directory.
"""

import base64
import json
import os
import re
import subprocess
import sys
import time

from mcp_client import HERE, TESSERA, Client, save_image, tessera


def check(label, ok):
    print(f"  {'ok  ' if ok else 'FAIL'} {label}")
    check.failures += 0 if ok else 1


check.failures = 0


def test_gtk():
    log = "gtk.log"

    def app_lines():
        with open(log) as f:
            lines = [line.strip() for line in f if line.startswith("APP ")]
        new = lines[app_lines.seen :]
        app_lines.seen = len(lines)
        return new

    app_lines.seen = 0

    with Client(log=log) as c:
        window = c.start_app("./gtk-test-app")
        check("start_app returns the window", window["title"] == "GTK test app")
        wid = window["id"]

        r = c.call("cursor_position", window_id=wid)
        check("no cursor_position before the pointer was there", r.get("isError"))

        r = c.call("zoom", window_id=wid, region=[0, 0, 100, 30])
        check("zoom needs a screenshot first", r.get("isError"))
        r = c.call("left_click", window_id=wid, coordinate=[200, 47], screenshot=True)
        check("click needs a screenshot first", r.get("isError"))
        # The failed click's screenshot counts, so the next click works
        check("failed click has a screenshot", save_image(r, "gtk-0.png"))

        r = c.call("left_click", window_id=wid, coordinate=[200, 47])
        check("click after the failed click's screenshot", not r.get("isError"))

        r = c.call("zoom", window_id=wid, region=[0, 0, 160, 30])
        check(
            "zoom on the menu bar",
            r["content"][0]["text"] == "Region [0, 0, 160, 30] at 8×"
            and save_image(r, "gtk-zoom.png"),
        )
        r = c.call("zoom", window_id=wid, region=[0, 100, 200, 220])
        check("zoom fits the output", r["content"][0]["text"].endswith(" at 6×"))
        for region, label in [
            ([50, 10, 10, 20], "inverted"),
            ([10, 10, 10, 20], "empty"),
            ([0, 0, 401, 10], "outside"),
        ]:
            r = c.call("zoom", window_id=wid, region=region)
            check(f"zoom on an {label} region is an error", r.get("isError"))
        c.call("type", window_id=wid, text="Hi ř€$")
        check("type", 'APP entry "Hi ř€$"' in app_lines())
        c.call("key", window_id=wid, text="ctrl+a")
        c.call("key", window_id=wid, text="Delete")
        check("key combination", 'APP entry ""' in app_lines())
        c.call("type", window_id=wid, text="ab")
        c.call("key", window_id=wid, text="Left")
        r = c.call("insert_text", window_id=wid, text="插入 ř")
        check("insert_text at the cursor", 'APP entry "a插入 řb"' in app_lines())
        c.call("key", window_id=wid, text="ctrl+a")
        c.call("key", window_id=wid, text="Delete")
        app_lines()
        c.call("left_click", window_id=wid, coordinate=[200, 85])
        check("left_click", "APP button clicked 1" in app_lines())
        r = c.call("cursor_position", window_id=wid)
        check("cursor_position", texts(r) == ["X=200, Y=85", "Cursor: default"])
        r = c.call("left_mouse_up", window_id=wid)
        check("left_mouse_up without left_mouse_down is an error", r.get("isError"))

        c.call("left_click", window_id=wid, coordinate=[200, 47])
        c.call("type", window_id=wid, text="abc")
        c.call("key", window_id=wid, text="Home")
        app_lines()
        start = time.monotonic()
        r = c.call("hold_key", window_id=wid, text="Right", duration=1)
        elapsed = time.monotonic() - start
        presses = sum(line.startswith("APP key Right") for line in app_lines())
        check(f"hold_key repeats the key ({presses} presses)", presses >= 10)
        check(f"hold_key holds for its duration ({elapsed:.2f} s)", 1 < elapsed < 2)
        r = c.call("hold_key", window_id=wid, text="Right", duration=301)
        check("hold_key duration out of range is an error", r.get("isError"))
        c.call("key", window_id=wid, text="ctrl+a")
        c.call("key", window_id=wid, text="Delete")
        app_lines()
        c.call(
            "scroll",
            window_id=wid,
            coordinate=[200, 200],
            scroll_direction="down",
            scroll_amount=3,
        )
        # One click is 1.5 of GTK's scroll units (wl_pointer.axis 15, which GTK
        # divides by 10), a unit being 25 for the list's page size of 125
        scrolled = [line for line in app_lines() if line.startswith("APP scroll ")]
        check(
            f"scroll ({scrolled})",
            scrolled == ["APP scroll 37", "APP scroll 75", "APP scroll 112"],
        )

        r = c.call("left_click", window_id=wid, coordinate=[20, 13], screenshot=True)
        check("click with a screenshot", save_image(r, "gtk-menu.png"))
        # GTK ignores clicks on menu items within about 0.5 s of the menu opening
        time.sleep(0.3)
        c.call("left_click", window_id=wid, coordinate=[48, 67])
        check("menu item by click", "APP menu Save" in app_lines())
        c.call("left_click", window_id=wid, coordinate=[20, 13])
        c.call("key", window_id=wid, text="Down", repeat=3)
        c.call("key", window_id=wid, text="Return")
        check("menu item by keyboard", "APP menu Quit" in app_lines())


def test_chromium():
    with Client(log="chromium.log") as c:
        r = c.call("start_app", program="./chromium.sh", screenshot=True)
        window = r["structuredContent"]["window"]
        pid = r["structuredContent"]["pid"]  # chromium.sh's, not the window's
        check("start_app returns the window", window["title"] == "ready")
        check("start_app with a screenshot", save_image(r, "chromium-0.png"))
        wid = window["id"]

        # A second instance hands the window over to the first and exits
        r = c.call("start_app", program="./chromium.sh")["structuredContent"]
        check(
            "start_app after a handover",
            r["exit"] == {"code": 0} and r["window"]["pid"] == window["pid"],
        )
        other = r["window"]["id"]
        r = c.call("cursor_position", window_id=other)
        check("no cursor_position in a fresh window", r.get("isError"))
        c.call("mouse_move", window_id=wid, coordinate=[30, 300])
        c.call("left_mouse_down", window_id=wid)
        r = c.call("left_click", window_id=other, coordinate=[10, 10])
        check(
            "no pointer actions in another window while a button is held",
            r.get("isError") and "pressed in window" in r["content"][0]["text"],
        )
        r = c.call("left_mouse_down", window_id=wid)
        check("left_mouse_down twice is an error", r.get("isError"))
        r = c.call("left_mouse_up", window_id=wid)
        check("left_mouse_up", not r.get("isError"))

        r = c.call("key", window_id=other, text="ctrl+w", screenshot=True)
        check(
            "no screenshot of a closed window",
            not r.get("isError") and "No screenshot" in r["content"][1]["text"],
        )
        check("closed window is reported", texts(r)[-1] == f"Window {other} closed.")

        def title():
            return next(w["title"] for w in c.windows() if w["id"] == wid)

        r = c.call("zoom", window_id=wid, region=[0, 50, 200, 200])
        check("zoom on list rows", save_image(r, "chromium-zoom.png"))
        # Zooming doesn't change the coordinates: this click must hit the entry
        c.call("left_click", window_id=wid, coordinate=[150, 42])
        c.call("type", window_id=wid, text="Hello, wörld! ř€")
        check("type", title().endswith("entry=Hello, wörld! ř€"))
        c.call("insert_text", window_id=wid, text="¡x")
        check("insert_text", title().endswith("entry=Hello, wörld! ř€¡x"))
        c.call("left_click", window_id=wid, coordinate=[358, 42], text="shift")
        check("left_click with shift", title().endswith("btn1+shift"))
        c.call("double_click", window_id=wid, coordinate=[30, 300])
        check("double_click", title().endswith("dbl"))
        c.call("right_click", window_id=wid, coordinate=[30, 300])
        check("right_click", title().endswith("ctx"))
        c.call(
            "left_click_drag",
            window_id=wid,
            start_coordinate=[12, 64],
            coordinate=[60, 100],
        )
        check("left_click_drag", "sel-text=Row 0" in title())
        # Outside the selection, since pressing on it would drag the selected text
        c.call("mouse_move", window_id=wid, coordinate=[12, 136])
        c.call("left_mouse_down", window_id=wid)
        c.call("mouse_move", window_id=wid, coordinate=[40, 154])
        c.call("mouse_move", window_id=wid, coordinate=[60, 172])
        c.call("left_mouse_up", window_id=wid)
        check("left_mouse_down and up", title().endswith("sel-text=Row 4 Row 5 Row 6"))

        c.call("left_click", window_id=wid, coordinate=[433, 42])
        c.screenshot(wid, "chromium-select.png")
        c.call("left_click", window_id=wid, coordinate=[428, 118])
        # The page also logs the selected text on mouseup, after the option
        check("select option in popup", "sel=Three" in title())

        # The page changes 150 ms after the click, after the button has redrawn
        c.call("left_click", window_id=wid, coordinate=[497, 42])
        check("settle waits for a delayed change", title().endswith("later"))
        # An endless animation: settling gives up after about a second
        start = time.monotonic()
        c.call("left_click", window_id=wid, coordinate=[551, 42])
        elapsed = time.monotonic() - start
        check(f"settle gives up on animations ({elapsed:.2f} s)", 0.9 < elapsed < 1.5)
        check("spin", title().endswith("spin"))
        c.screenshot(wid, "chromium-spin.png")

        r = c.call("left_click", window_id=wid, coordinate=[5000, 10])
        check("out of bounds is an error", r.get("isError"))
        r = c.call("key", window_id=wid, text="NoSuchKey")
        check("unknown key is an error", r.get("isError"))

        # The page resizes its window on F2
        c.call("key", window_id=wid, text="F2")
        r = c.call("zoom", window_id=wid, region=[0, 0, 100, 100])
        check(
            "zoom after a resize is an error",
            r.get("isError") and "resized" in r["content"][0]["text"],
        )

        # Closing the last window quits Chromium
        notes = notes_of(c.call("key", window_id=wid, text="ctrl+w"))
        if len(notes) < 2:
            notes += notes_of(c.call("wait", duration=1))
        check(
            f"last window closed and app exit ({notes})",
            notes == [f"Window {wid} closed.", f"App exited: pid={pid} code=0"],
        )


def test_start_app():
    with Client(log="start_app.log") as c:
        # Leaves a process behind in its group, for after the compositor exits
        c.call("start_app", program="sh", args=["-c", "sleep 123.25 & exit 0"])
        r = c.call("start_app", program="false")
        check("app that fails", r["structuredContent"]["exit"] == {"code": 1})
        r = c.call(
            "start_app", program="sh", args=["-c", "echo no display >&2; exit 2"]
        )
        check(
            "app that fails with output",
            r["structuredContent"].get("output") == "no display",
        )
        r = c.call("start_app", program="./no-such-program")
        check("missing program is an error", r.get("isError"))
        start = time.monotonic()
        r = c.call("wait", duration=0.5)
        elapsed = time.monotonic() - start
        check(f"wait ({elapsed:.2f} s)", not r.get("isError") and 0.5 <= elapsed < 0.8)
        r = c.call("wait", duration=0)
        check("wait without a duration is an error", r.get("isError"))

        # Each gets its own window, although Chromium's window opens first
        delayed = ["sh", "-c", "sleep 0.3; exec ./gtk-test-app"]
        # Without the activation token, the process tree tells the windows apart
        no_token = ["env", "-u", "XDG_ACTIVATION_TOKEN", "-u", "DESKTOP_STARTUP_ID"]
        for label, command in [
            ("token", delayed),
            ("process tree", no_token + delayed),
        ]:
            gtk, chromium = c.call_all(
                ("start_app", {"program": command[0], "args": command[1:]}),
                ("start_app", {"program": "./chromium.sh"}),
            )
            gtk = gtk["structuredContent"]["window"]
            chromium = chromium["structuredContent"]["window"]
            check(
                f"concurrent start_app by {label}",
                gtk["app_id"] == "gtk-test-app"
                and chromium["app_id"].startswith("chrome-"),
            )
            for window in (gtk, chromium):
                c.call("close_window", window_id=window["id"])
            c.call("wait", duration=1)
    for _ in range(50):
        left = subprocess.run(["pgrep", "-f", "^sleep 123.25"], check=False)
        if left.returncode == 1:
            break
        time.sleep(0.02)
    check("processes of an exited app are stopped", left.returncode == 1)


def test_preview():
    with Client(log="preview.log") as c:
        r = c.call("preview_windows")
        check(
            "preview with no windows", r["content"][0]["text"] == "No windows are open"
        )
        gtk = c.start_app("./gtk-test-app")["id"]
        chromium = c.start_app("./chromium.sh")["id"]
        r = c.call("preview_windows")
        content = r["content"]
        check(
            "preview of every window",
            [b["type"] for b in content] == ["text", "image"] * 2
            and content[0]["text"].startswith(f'Window {gtk}: "GTK test app"')
            and content[2]["text"].startswith(f"Window {chromium}: "),
        )
        for i, name in enumerate(["gtk", "chromium"]):
            with open(f"preview-{name}.png", "wb") as f:
                f.write(base64.b64decode(content[2 * i + 1]["data"]))
        r = c.call("preview_windows", window_ids=[chromium, 999])
        check(
            "preview of chosen windows",
            [b["type"] for b in r["content"]] == ["text", "image", "text"]
            and r["content"][2]["text"] == "Window 999: no such window",
        )
        # A preview doesn't count as a screenshot for coordinates
        r = c.call("left_click", window_id=gtk, coordinate=[10, 10])
        check("no clicks after only a preview", r.get("isError"))


def test_windows():
    with Client(log="windows.log") as c:

        def info(wid):
            return next((w for w in c.windows() if w["id"] == wid), None)

        gtk = c.start_app("./gtk-test-app")["id"]
        r = c.call("screenshot", window_id=gtk)
        check(
            "screenshot text",
            r["content"][0]["text"] == f"Window {gtk}, 400×300 pixels."
            and r["content"][1]["type"] == "image",
        )
        check("size", info(gtk)["size"] == [400, 300])

        # GTK keeps a minimum height
        r = c.call("resize_window", window_id=gtk, size=[200, 60])
        check("resize_window", not r.get("isError"))
        small = info(gtk)["size"]
        check(f"resized GTK window ({small})", small[0] == 200 and small[1] < 300)
        c.screenshot(gtk, "windows-gtk-small.png")
        c.call("left_click", window_id=gtk, coordinate=[20, 13])
        check("has_popups with the menu open", info(gtk)["has_popups"])
        c.call("key", window_id=gtk, text="Down", repeat=4)
        c.call("key", window_id=gtk, text="Return")
        check("no popups once the menu closed", not info(gtk)["has_popups"])
        dialog = c.wait_for_window(lambda w: w["title"] == "Test dialog", timeout=5)
        check("dialog has its parent", dialog["parent"] == gtk)
        r = c.call("list_clients")
        clients = r["structuredContent"]["clients"]
        owner = next((cl for cl in clients if cl["id"] == dialog["client"]), None)
        check(
            f"list_clients: dialog's client has both windows ({clients})",
            owner is not None
            and owner["windows"] == [gtk, dialog["id"]]
            and owner["pid"] == dialog["pid"]
            and owner["name"] == "gtk-test-app",
        )
        check("main window has no parent", info(gtk)["parent"] is None)

        r = c.call("close_window", window_id=dialog["id"])
        check(
            "close_window on a dialog",
            r["content"][0]["text"] == f"Window {dialog['id']} closed."
            and info(dialog["id"]) is None,
        )
        r = c.call("resize_window", window_id=gtk, size=[0, 100])
        check("resize_window to 0 is an error", r.get("isError"))
        r = c.call("close_window", window_id=gtk)
        check("close_window on GTK", info(gtk) is None)
        r = c.call("close_window", window_id=gtk)
        check("close_window on a closed window is an error", r.get("isError"))

        chromium = c.start_app("./chromium.sh")["id"]
        c.screenshot(chromium, "windows-chromium.png")
        r = c.call("resize_window", window_id=chromium, size=[500, 300])
        r = c.call("left_click", window_id=chromium, coordinate=[10, 10])
        check(
            "click after resize_window is an error",
            r.get("isError") and "resized" in r["content"][0]["text"],
        )
        r = c.call("screenshot", window_id=chromium)
        check(
            "screenshot after resize_window",
            r["content"][0]["text"] == f"Window {chromium}, 500×300 pixels.",
        )
        # Short enough that the <select> popup sticks out
        c.call("resize_window", window_id=chromium, size=[500, 60])
        c.screenshot(chromium, "windows-chromium-short.png")
        c.call("left_click", window_id=chromium, coordinate=[433, 42])
        popup = info(chromium)
        check(
            f"size includes the popup ({popup['size']})",
            popup["has_popups"] and popup["size"][1] > 60,
        )
        c.screenshot(chromium, "windows-chromium-popup.png")
        c.call("key", window_id=chromium, text="Escape")
        check("popup closed", info(chromium)["size"] == [500, 60])
        c.call("left_click", window_id=chromium, coordinate=[433, 42])
        r = tessera("window", "dismiss-popups", str(chromium))
        check(
            "dismiss-popups closes Chromium's popup",
            r.stdout.strip() == "dismissed=1" and not info(chromium)["has_popups"],
        )
        r = c.call(
            "resize_window", window_id=chromium, size=[600, 400], screenshot=True
        )
        check(
            "resize_window with a screenshot",
            r["content"][1]["text"] == f"Window {chromium}, 600×400 pixels."
            and save_image(r, "windows-chromium-resized.png"),
        )
        # The entry; the title bar's icon would open a menu
        r = c.call("left_click", window_id=chromium, coordinate=[150, 42])
        check("click after resize_window's screenshot", not r.get("isError"))
        r = c.call("resize_window", window_id=chromium, size=[5000, 400])
        check(
            "resize_window clamps",
            "1280×400 pixels (clamped" in r["content"][0]["text"],
        )
        check("clamped size", info(chromium)["size"] == [1280, 400])
        c.call("close_window", window_id=chromium)
        check("close_window on Chromium", info(chromium) is None)


def test_batch():
    with Client(log="batch.log") as c:
        r = c.call("start_app", program="./chromium.sh", screenshot=True)
        wid = r["structuredContent"]["window"]["id"]

        def title():
            return next(w["title"] for w in c.windows() if w["id"] == wid)

        def step(action, **params):
            return {"action": action, "input": {"window_id": wid, **params}}

        r = c.call(
            "run_actions",
            actions=[
                step("left_click", coordinate=[150, 42]),
                step("type", text="batch"),
                step("key", text="Return"),
            ],
        )
        check(
            "run_actions",
            not r.get("isError")
            and texts(r)[0]
            == f"1. left_click (window {wid}): OK\n2. type (window {wid}): OK\n"
            f"3. key (window {wid}): OK"
            and title().endswith("entry=batch | key=Enter"),
        )
        check("run_actions screenshot", save_image(r, "batch.png"))

        # Validation fails, so nothing runs
        r = c.call(
            "run_actions",
            actions=[
                step("type", text="x"),
                step("key", text="NoSuchKey"),
                step("left_click", coordinate=[5000, 0]),
                {"action": "wait", "input": {"duration": 0.1}},
            ],
            screenshot_after=False,
        )
        check(
            f"invalid run_actions ({texts(r)})",
            r.get("isError")
            and texts(r)[0].startswith(f"1. type (window {wid}): Not executed:")
            and f'2. key (window {wid}): ERROR: unknown key "NoSuchKey"' in texts(r)[0]
            and "3. left_click" in texts(r)[0]
            and "outside" in texts(r)[0]
            and "4. wait: Not executed" in texts(r)[0]
            and len(r["content"]) == 1
            and title().endswith("key=Enter"),
        )
        r = c.call("run_actions", actions=[step("key", text="a", screenshot=True)])
        check("screenshot in a step is invalid", "screenshot_after" in texts(r)[0])
        r = c.call("run_actions", actions=[step("key", txt="a")])
        check("unknown parameter is invalid", 'unknown parameter "txt"' in texts(r)[0])

        # A second window, closed by step 1, so step 2 fails while running
        other = c.start_app("./chromium.sh")["id"]
        c.screenshot(other, "batch-other.png")
        r = c.call(
            "run_actions",
            actions=[
                {"action": "key", "input": {"window_id": other, "text": "ctrl+w"}},
                {"action": "type", "input": {"window_id": other, "text": "x"}},
                step("type", text="never"),
            ],
        )
        check(
            f"run_actions stops at a failure ({texts(r)})",
            r.get("isError")
            and texts(r)[0]
            == f"1. key (window {other}): OK\n"
            f"2. type (window {other}): ERROR: no window with ID {other}\n"
            f"3. type (window {wid}): Not executed: an earlier action in this batch "
            "failed."
            and f"Window {other} closed." in texts(r)
            and f"No screenshot: window {other}: no such window" in texts(r)
            and not title().endswith("never"),
        )

        r = c.call(
            "run_actions", actions=[step("key", text="a")], screenshot_after=False
        )
        check(
            "screenshot_after false",
            len(r["content"]) == 1 and title().endswith("entry=batcha"),
        )


def test_clipboard():
    log = "clipboard.log"

    def gtk_entry():
        with open(log) as f:
            lines = [line.strip() for line in f if line.startswith("APP entry ")]
        return lines[-1] if lines else None

    with Client(log=log) as c:
        r = c.call("get_clipboard")
        check("empty clipboard is an error", r.get("isError"))

        gtk = c.start_app("./gtk-test-app")["id"]
        chromium = c.start_app("./chromium.sh")["id"]
        c.screenshot(gtk, "clipboard-gtk.png")
        c.screenshot(chromium, "clipboard-chromium.png")

        def title():
            return next(w["title"] for w in c.windows() if w["id"] == chromium)

        def text(r):
            return texts(r)[0] if not r.get("isError") else f"error: {texts(r)}"

        # Copy in GTK, read it, and paste it in Chromium
        c.call("left_click", window_id=gtk, coordinate=[200, 47])
        c.call("type", window_id=gtk, text="from GTK ř")
        c.call("key", window_id=gtk, text="ctrl+a")
        c.call("key", window_id=gtk, text="ctrl+c")
        r = c.call("get_clipboard")
        check(
            f"get_clipboard after copying in GTK ({text(r)})", text(r) == "from GTK ř"
        )
        c.call("left_click", window_id=chromium, coordinate=[150, 42])
        c.call("key", window_id=chromium, text="ctrl+v")
        check(
            f"paste GTK's text in Chromium ({title()})",
            title().endswith("entry=from GTK ř"),
        )

        r = c.call("set_clipboard", text="from the agent €")
        check("set_clipboard", text(r) == "Put 16 characters on the clipboard.")
        c.call("key", window_id=chromium, text="ctrl+a")
        c.call("key", window_id=chromium, text="ctrl+v")
        check(
            f"paste in Chromium ({title()[-40:]})",
            title().endswith("entry=from the agent €"),
        )
        c.call("left_click", window_id=gtk, coordinate=[200, 47])
        c.call("key", window_id=gtk, text="ctrl+a")
        c.call("key", window_id=gtk, text="ctrl+v")
        check(
            f"paste in GTK ({gtk_entry()})",
            gtk_entry() == 'APP entry "from the agent €"',
        )
        r = c.call("get_clipboard")
        check("get_clipboard after set_clipboard", text(r) == "from the agent €")

        # A large text both ways, through Chromium
        big = "".join(f"{i:07d} " for i in range(12_500))  # 100 kB
        c.call("set_clipboard", text=big)
        c.call("left_click", window_id=chromium, coordinate=[150, 42])
        c.call("key", window_id=chromium, text="ctrl+a")
        c.call("key", window_id=chromium, text="ctrl+v")
        c.call("key", window_id=chromium, text="ctrl+a")
        c.call("key", window_id=chromium, text="ctrl+c")
        r = c.call("get_clipboard")
        check(
            f"100 kB through Chromium ({len(text(r))} characters)",
            text(r) == big,
        )

        # The primary selection: selecting copies, middle click pastes
        c.call("left_click", window_id=gtk, coordinate=[200, 47])
        c.call("key", window_id=gtk, text="ctrl+a")
        c.call("type", window_id=gtk, text="selected in GTK")
        c.call("key", window_id=gtk, text="ctrl+a")
        r = c.call("get_clipboard", selection="primary")
        check(
            f"primary selection after selecting in GTK ({text(r)})",
            text(r) == "selected in GTK",
        )
        r = c.call("get_clipboard")
        check(
            f"selecting leaves the clipboard alone ({text(r)[:20]})",
            text(r) == big,
        )
        c.call("left_click", window_id=chromium, coordinate=[150, 42])
        c.call("key", window_id=chromium, text="ctrl+a")
        c.call("key", window_id=chromium, text="Delete")
        r = c.call("set_clipboard", text="primary from the agent", selection="primary")
        check(
            f"set_clipboard primary ({text(r)})",
            text(r) == "Put 22 characters on the primary selection.",
        )
        c.call("middle_click", window_id=chromium, coordinate=[150, 42])
        check(
            f"middle click pastes in Chromium ({title()[-40:]})",
            title().endswith("entry=primary from the agent"),
        )
        c.call("left_click", window_id=gtk, coordinate=[200, 47])
        c.call("key", window_id=gtk, text="ctrl+a")
        c.call("key", window_id=gtk, text="Delete")
        c.call("set_clipboard", text="primary in GTK", selection="primary")
        c.call("middle_click", window_id=gtk, coordinate=[200, 47])
        check(
            f"middle click pastes in GTK ({gtk_entry()})",
            gtk_entry() == 'APP entry "primary in GTK"',
        )
        r = c.call("get_clipboard")
        check(
            f"the clipboard is unchanged ({text(r)[:20]})",
            text(r) == big,
        )


def texts(result):
    return [b["text"] for b in result["content"] if b["type"] == "text"]


def notes_of(result):
    """The event notes in the result of an action without a screenshot."""
    return [line for text in texts(result)[1:] for line in text.splitlines()]


def test_notes():
    with Client(log="notes.log") as c:
        r = c.call("start_app", program="sh", args=["-c", "sleep 6; exit 1"])
        pid = r["structuredContent"]["pid"]
        check("no window, no exit yet", r["structuredContent"]["exit"] is None)
        r = c.call("wait", duration=1.5)
        check(
            "later exit is reported",
            texts(r) == ["OK", f"App exited: pid={pid} code=1"],
        )
        r = c.call("wait", duration=0.1)
        check("notes are reported once", texts(r) == ["OK"])

        r = c.call("start_app", program="./gtk-test-app")
        check("no note about start_app's own window", len(r["content"]) == 1)
        gtk = r["structuredContent"]["window"]["id"]
        c.call("screenshot", window_id=gtk)
        c.call("left_click", window_id=gtk, coordinate=[20, 13])
        c.call("key", window_id=gtk, text="Down", repeat=4)
        r = c.call("key", window_id=gtk, text="Return", screenshot=True)
        dialogs = [w for w in c.windows() if w["title"] == "Test dialog"]
        dialog = dialogs[0]["id"] if dialogs else None
        gtk_pid = dialogs[0]["pid"] if dialogs else None
        note = (
            f'New window: id={dialog} app_id="gtk-test-app" title="Test dialog" '
            f"parent={gtk} pid={gtk_pid}"
        )
        types = [b["type"] for b in r["content"]]
        check(
            "new dialog is reported with the action, before the screenshot",
            texts(r)[:2] == ["OK", note] and types == ["text"] * 3 + ["image"],
        )
        r = c.call("close_window", window_id=dialog)
        check(
            "close_window doesn't repeat itself",
            texts(r) == [f"Window {dialog} closed."],
        )
        c.call("left_click", window_id=gtk, coordinate=[20, 13])
        c.call("key", window_id=gtk, text="Down", repeat=4)
        c.call("key", window_id=gtk, text="Return")
        dialog = c.wait_for_window(lambda w: w["title"] == "Test dialog", timeout=5)
        r = c.call("key", window_id=dialog["id"], text="Escape")
        check(
            "closed dialog is reported",
            texts(r) == ["OK", f"Window {dialog['id']} closed."],
        )
        r = c.call("list_windows")
        check("list_windows has no notes", len(r["content"]) == 1)


def screenshot_sizes(r):
    """The image size and full size from a screenshot's text line in a result."""
    pattern = r"Window \d+, (\d+)×(\d+) pixels(?: \(scaled down from (\d+)×(\d+)\))?\."
    for text in texts(r):
        if m := re.fullmatch(pattern, text):
            size = [int(m[1]), int(m[2])]
            return size, [int(m[3]), int(m[4])] if m[3] else size
    return None, None


def test_scale():
    log = "scale.log"
    with Client(log=log, args=["--scale", "2"]) as c:
        wid = c.start_app("./gtk-test-app")["id"]
        r = c.call("screenshot", window_id=wid)
        size, full = screenshot_sizes(r)
        check("scale 2: GTK at twice the size", size == full == [800, 600])
        save_image(r, "scale-gtk.png")
        c.call("left_click", window_id=wid, coordinate=[400, 170])
        with open(log) as f:
            check("scale 2: click lands", "APP button clicked 1" in f.read())
        r = c.call("cursor_position", window_id=wid)
        check(
            "scale 2: cursor_position",
            texts(r) == ["X=400, Y=170", "Cursor: default"],
        )

        r = c.call("start_app", program="./chromium.sh", screenshot=True)
        cid = r["structuredContent"]["window"]["id"]
        size, full = screenshot_sizes(r)
        check("scale 2: Chromium at twice the size", full == [1336, 916])
        save_image(r, "scale-chromium.png")
        # The entry at (150, 42) in logical pixels, in the scaled-down screenshot
        f = 2 * size[0] / full[0]
        c.call("left_click", window_id=cid, coordinate=[round(150 * f), round(42 * f)])
        c.call("type", window_id=cid, text="sharp")
        title = next(w["title"] for w in c.windows() if w["id"] == cid)
        check("scale 2: Chromium click lands", title.endswith("entry=sharp"))

    with Client(log="large.log", args=["--output-size", "2560x1440"]) as c:
        r = c.call("start_app", program="./chromium.sh")
        wid = r["structuredContent"]["window"]["id"]
        r = c.call("resize_window", window_id=wid, size=[9999, 9999], screenshot=True)
        check(
            "large output: resize clamps to it",
            "2560×1440 pixels (clamped" in texts(r)[0],
        )
        size, full = screenshot_sizes(r)
        check(
            f"large output: screenshot scaled down to {size}",
            full == [2560, 1440]
            and size[0] <= 1568
            and abs(size[0] / size[1] - 16 / 9) < 0.01,
        )
        save_image(r, "large-chromium.png")
        f = size[0] / 2560
        r = c.call("list_windows")
        check(
            "large output: list_windows gives the scaled size",
            r["structuredContent"]["windows"][0]["size"] == size,
        )
        # The entry at (150, 42) in full-resolution pixels
        c.call("left_click", window_id=wid, coordinate=[round(150 * f), round(42 * f)])
        c.call("type", window_id=wid, text="large")
        title = next(w["title"] for w in c.windows() if w["id"] == wid)
        check("large output: click lands", title.endswith("entry=large"))
        r = c.call("zoom", window_id=wid, region=[0, 0, size[0], size[1]])
        zoom_size = None
        for block in r["content"]:
            if block["type"] == "image":
                png = base64.b64decode(block["data"])
                zoom_size = [int.from_bytes(png[16:20]), int.from_bytes(png[20:24])]
        check(f"large output: zoom within the limits ({zoom_size})", zoom_size == size)
        r = c.call("zoom", window_id=wid, region=[0, 0, 200, 100])
        check("large output: zoom on a region", save_image(r, "large-zoom.png"))


def png_size(path):
    with open(path, "rb") as f:
        png = f.read(24)
    return [int.from_bytes(png[16:20]), int.from_bytes(png[20:24])]


def app_lines_of(log):
    """A function returning the test apps' new `APP ...` lines in a log on each call."""
    seen = 0

    def new_lines():
        nonlocal seen
        with open(log) as f:
            lines = [line.strip() for line in f if line.startswith("APP ")]
        new, seen = lines[seen:], len(lines)
        return new

    return new_lines


def test_cli():
    app_lines = app_lines_of("cli.log")
    with Client(log="cli.log") as c:
        instructions = c.initialize["result"].get("instructions", "")
        check(
            "the instructions point at the CLI", TESSERA.split("/")[-1] in instructions
        )
        events = subprocess.Popen(
            [TESSERA, "events", "--timeout", "20"],
            cwd=HERE,
            stdout=subprocess.PIPE,
            text=True,
        )
        time.sleep(0.3)

        r = tessera("run", "./gtk-test-app")
        m = re.match(r'pid=(\d+) window=(\d+) app_id="gtk-test-app"', r.stdout)
        check("run starts the app and prints its window", r.returncode == 0 and m)
        pid, wid = int(m[1]), int(m[2])
        r = c.call("list_windows")
        notes = "\n".join(texts(r))
        check("the MCP notes tell about the window", f"New window: id={wid}" in notes)
        size = next(
            w["size"] for w in r["structuredContent"]["windows"] if w["id"] == wid
        )

        # The CLI runs in the testing directory; screenshots go here
        path = os.path.abspath("cli.png")
        r = tessera("screenshot", str(wid), "-o", path)
        check(
            "screenshot saves a PNG",
            r.returncode == 0
            and png_size(path) == size
            and r.stdout.startswith(f'id=1 path="{path}"'),
        )
        r = c.call("left_click", window_id=wid, coordinate=[10, 10])
        check("a CLI screenshot isn't the MCP tools' screenshot", r.get("isError"))

        r = tessera("--json", "windows")
        check("windows as JSON", [w["id"] for w in json.loads(r.stdout)] == [wid])
        r = tessera("wait", "window", "--app-id", "gtk-test-app")
        check("wait window finds an open window", r.stdout.startswith(f"id={wid} "))
        r = tessera("wait", "idle", str(wid))
        check("wait idle", r.returncode == 0)

        # Input in logical coordinates, which are the screenshot's at scale 1
        w = str(wid)
        app_lines()
        r = tessera("click", w, "--at", "200,85")
        check("click", r.returncode == 0 and "APP button clicked 1" in app_lines())
        r = tessera("mouse", "position", w)
        check("pointer", r.stdout.strip().startswith("x=200 y=85"))
        tessera("click", w, "--at", "200,47")
        tessera("type", w, "ab")
        r = tessera("key", w, "Left", "Left")
        tessera("ime", "insert", w, "插入")
        check("type, key, insert", 'APP entry "插入ab"' in app_lines())
        subprocess.run(
            [TESSERA, "type", w], input="cd", text=True, cwd=HERE, check=False
        )
        check("type from stdin", 'APP entry "插入cdab"' in app_lines())
        tessera("key", w, "ctrl+a", "ctrl+c")
        r = tessera("clipboard", "get")
        check("clipboard get", r.stdout == "插入cdab")
        tessera("clipboard", "set", "pasted")
        tessera("key", w, "ctrl+a", "ctrl+v")
        check("clipboard set", 'APP entry "pasted"' in app_lines())
        r = tessera("scroll", w, "down", "2", "--at", "200,200")
        check("scroll", any(line.startswith("APP scroll") for line in app_lines()))

        def scrolls():
            return [line for line in app_lines() if line.startswith("APP scroll")]

        tessera("scroll", w, "down", "--steps", "4", "--at", "200,200")
        check("scroll with a high-resolution wheel", len(scrolls()) == 4)
        tessera("scroll", w, "down", "--source", "finger", "--pixels", "100")
        time.sleep(1.5)
        n = len(scrolls())
        check(f"finger scrolling goes on kinetically ({n} scrolls)", n > 11)
        tessera("scroll", w, "up", "--source", "finger", "--pixels", "50", "--no-stop")
        check("finger scrolling without a stop", len(scrolls()) == 10)
        time.sleep(0.3)
        tessera("scroll", w, "up", "--source", "finger", "--pixels", "0")
        time.sleep(0.5)
        check("a stop after a pause doesn't fling", scrolls() == [])

        # Touchpad gestures, which GTK 3 reports, but for holds
        def gestures():
            prefixes = ("APP swipe", "APP pinch")
            return [line for line in app_lines() if line.startswith(prefixes)]

        gestures()
        tessera(
            "pointer-gesture",
            "swipe",
            w,
            "--at",
            "200,200",
            "--by",
            "30,-10",
            "--steps",
            "2",
        )
        check(
            "gesture swipe",
            gestures()
            == [
                "APP swipe begin fingers=3 by 0.0,0.0",
                "APP swipe update fingers=3 by 15.0,-5.0",
                "APP swipe update fingers=3 by 15.0,-5.0",
                "APP swipe end fingers=3 by 0.0,0.0",
            ],
        )
        pinch = ["--steps", "2", "--scale", "0.5", "--rotate", "-30", "--no-end"]
        tessera("pointer-gesture", "pinch", w, *pinch)
        r = tessera("pointer-gesture", "swipe", w)
        check("one gesture at a time", "pinch gesture is in progress" in r.stderr)
        tessera(
            "pointer-gesture", "pinch", w, "--steps", "1", "--scale", "2", "--cancel"
        )
        lines = gestures()
        check(
            "gesture pinch goes on and is cancelled",
            [line.split(" scale=")[-1] for line in lines]
            == ["1.00 turn=0.0", "0.75 turn=-15.0", "0.50 turn=-15.0"]
            + ["1.00 turn=0.0", "1.00 turn=0.0"]
            and lines[-1].startswith("APP pinch cancel "),
        )
        r = tessera("pointer-gesture", "hold", w, "--seconds", "0.1")
        check("gesture hold", r.returncode == 0 and gestures() == [])

        # Touch and text input
        r = tessera("device", "list")
        check("device list", r.stdout.split() == ["pointer", "keyboard"])
        r = tessera("touch", "tap", w, "--at", "200,85")
        check("tap needs a touchscreen", "no touch" in r.stderr)
        tessera("device", "add", "touch")
        tessera("touch", "tap", w, "--at", "200,85")
        check("tap", "APP button clicked 2" in app_lines())
        tessera("touch", "tap", w, "--at", "200,47")
        r = tessera("ime", "status", w)
        check("text-input", r.stdout.strip() == f"window={w} purpose=normal")
        tessera("key", w, "ctrl+a", "Delete")
        app_lines()
        tessera("ime", "preedit", w, "ni")
        tessera("screenshot", w, "-o", os.path.abspath("cli-preedit.png"))
        check("preedit doesn't change the text", app_lines() == [])
        tessera("ime", "insert", w, "你")
        check("insert replaces the preedit", app_lines() == ['APP entry "你"'])
        tessera("device", "remove", "touch")

        commits = subprocess.Popen(
            [TESSERA, "events", "--commits", "--window", w, "--timeout", "1.5"],
            cwd=HERE,
            stdout=subprocess.PIPE,
            text=True,
        )
        time.sleep(0.3)
        tessera("click", w, "--at", "200,85")
        out, _ = commits.communicate(timeout=20)
        check(
            "events --commits",
            out.startswith(f"committed window={w} ")
            and " role=toplevel buffer=attached size=" in out
            and " damage=" in out,
        )
        r = tessera("click", w, "--at", "200,85", "--screenshot", "999")
        check("an unknown screenshot is an error", r.returncode == 1)
        r = tessera("click", w, "--at", "400,85")
        check("a position outside the window is an error", "outside" in r.stderr)
        r = tessera("mouse", "up", w)
        check("mouse-up without mouse-down is an error", r.returncode == 1)
        tessera("click", w, "--at", "20,13")
        r = tessera("window", "dismiss-popups", w)
        check("dismiss-popups closes the menu", r.stdout.strip() == "dismissed=1")
        r = tessera("windows")
        check("no popups after dismiss-popups", " popups" not in r.stdout)
        r = tessera("window", "resize", w, "500x350")
        check("resize", r.stdout.strip() == "size=500x350")
        r = tessera("click", w, "--at", "10,10", "--screenshot", "1")
        check("a screenshot before a resize is stale", "resized" in r.stderr)

        waiting = subprocess.Popen(
            [TESSERA, "wait", "window", "--new", "--app-id", "gtk-test-app"],
            cwd=HERE,
            stdout=subprocess.PIPE,
            text=True,
        )
        time.sleep(0.3)
        second = c.start_app("./gtk-test-app")["id"]
        out, _ = waiting.communicate(timeout=20)
        check("wait window --new waits for a new one", out.startswith(f"id={second} "))
        c.call("close_window", window_id=second)

        r = tessera("window", "close", str(wid))
        check("close", r.stdout.strip() == "closed")
        r = tessera("wait", "closed", str(wid))
        check("wait closed", r.returncode == 0)
        r = tessera("wait", "exit", str(pid))
        check("wait exit", r.stdout.strip() == "code=0")
        r = tessera("logs", "--stdout", str(pid))
        logged = r.stdout.splitlines()
        check(
            "logs has the app's output",
            'APP entry "插入cdab"' in logged
            and "APP button clicked 1" in logged
            and all(line.startswith("APP ") for line in logged),
        )
        r = tessera("logs", "-n", "1", "--stdout", str(pid))
        check("logs -n", r.stdout.splitlines() == logged[-1:])
        r = tessera("apps")
        check(
            "apps",
            any(
                re.fullmatch(rf'pid={pid} code=0 command="/\S*/gtk-test-app"', line)
                for line in r.stdout.splitlines()
            ),
        )

        out, _ = events.communicate(timeout=20)
        print(out)
        lines = out.splitlines()
        check(
            "events",
            any(line.startswith(f"window-created id={wid} ") for line in lines)
            and f"window-closed id={wid}" in lines
            and f"app-exited pid={pid} code=0" in lines,
        )

    # At scale 2, logical positions and screenshot pixels differ
    app_lines = app_lines_of("cli-scale.log")
    with Client(log="cli-scale.log", args=["--scale", "2"]):
        r = tessera("run", "./gtk-test-app")
        w = re.search(r"window=(\d+)", r.stdout)[1]
        r = tessera("screenshot", w, "-o", os.path.abspath("cli-scale.png"))
        shot = re.match(r"id=(\d+) ", r.stdout)[1]
        check(
            "scale 2: full resolution",
            png_size(os.path.abspath("cli-scale.png")) == [800, 600],
        )
        app_lines()
        tessera("click", w, "--at", "400,170", "--screenshot", shot)
        check(
            "scale 2: click in screenshot pixels", "APP button clicked 1" in app_lines()
        )
        tessera("click", w, "--at", "200,85")
        check("scale 2: click in logical pixels", "APP button clicked 2" in app_lines())
        r = tessera("mouse", "position", w, "--screenshot", shot)
        check(
            "scale 2: pointer in screenshot pixels", r.stdout.startswith("x=400 y=170")
        )


def test_cli_chromium():
    """Touch in Chromium, whose lists scroll by touch (GTK 3's don't), touchpad holds
    and pinches (GTK 3 has no holds), and server-side decorations."""
    with Client(log="cli-chromium.log", args=["--server-side-decorations"]):
        tessera("device", "add", "touch")
        r = tessera("run", "--timeout", "15", "./chromium.sh")
        w = re.search(r"window=(\d+)", r.stdout)[1]
        # Without a title bar and shadows: the size asked for
        check("Chromium takes server-side decorations", " size=700x500" in r.stdout)
        r = tessera("window", "decorations", w)
        check("decorations", r.stdout.strip() == "server")

        def title():
            windows = json.loads(tessera("--json", "windows").stdout)
            return next(window["title"] for window in windows if str(window["id"]) == w)

        tessera("touch", "swipe", w, "--from", "200,200", "--to", "200,100")
        check("swipe scrolls the list", "scroll=" in title())
        tessera("touch", "tap", w, "--at", "358,18")
        check("tap", "btn1" in title())

        # Touchpad gestures: resting fingers stop kinetic scrolling, pinches zoom
        def scroll_top():
            return int(re.findall(r"scroll=(\d+)", title())[-1])

        finger = ["--source", "finger", "--at", "200,200"]
        tessera("scroll", w, "up", *finger, "--pixels", "5000")
        # Without a hold, this flings the 1600-pixel list to its end in about 0.7 s
        tessera(
            "scroll", w, "down", *finger, "--pixels", "40", "--steps", "8", "--no-wait"
        )
        time.sleep(0.05)
        tessera("pointer-gesture", "hold", w, "--seconds", "0.1")
        stopped = scroll_top()
        time.sleep(0.5)
        check(
            f"a hold stops kinetic scrolling (at {stopped})",
            0 < stopped < 1600 and scroll_top() == stopped,
        )
        tessera("pointer-gesture", "pinch", w, "--at", "200,200", "--scale", "2")
        check("a pinch zooms", title().endswith("zoom=2.00"))
        tessera("pointer-gesture", "pinch", w, "--scale", "0.5")
        check("and back", title().endswith("zoom=1.00"))
        # Chromium keeps the mode it started with
        r = tessera("window", "decorations", w, "client")
        check("decorations sets the mode", r.stdout.strip() == "client")


TESTS = {
    "start_app": test_start_app,
    "gtk": test_gtk,
    "chromium": test_chromium,
    "preview": test_preview,
    "windows": test_windows,
    "notes": test_notes,
    "batch": test_batch,
    "clipboard": test_clipboard,
    "scale": test_scale,
    "cli": test_cli,
    "cli_chromium": test_cli_chromium,
}


def build_gtk_test_app():
    """Builds gtk-test-app if it is missing or older than its source, so that a stale
    binary can't fail the checks that depend on its layout."""
    binary = os.path.join(HERE, "gtk-test-app")
    source = binary + ".c"
    if os.path.exists(binary) and os.path.getmtime(binary) >= os.path.getmtime(source):
        return
    print("building gtk-test-app")
    flags = subprocess.run(
        ["pkg-config", "--cflags", "--libs", "gtk+-3.0"],
        check=True,
        capture_output=True,
        text=True,
    ).stdout.split()
    subprocess.run(["cc", "-o", binary, source, *flags], check=True)


build_gtk_test_app()
for name in sys.argv[1:] or TESTS:
    print(name)
    TESTS[name]()
print(f"{check.failures} failures")
sys.exit(1 if check.failures else 0)
