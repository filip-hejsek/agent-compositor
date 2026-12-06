"""Drives both test apps through the MCP server and checks what they received.

Run from anywhere, after `cargo build` and building gtk-test-app (see README.md):

    python3 testing/smoke_test.py [start_app|gtk|chromium|preview|windows|notes|batch|clipboard|scale|accessibility|portal]...

Coordinates are hard-coded for the test apps' layouts; if a check fails, look at the
screenshots this saves in the current directory.
"""

import base64
import os
import re
import subprocess
import sys
import time

from mcp_client import Client, save_image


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
        c.call("left_click", window_id=wid, coordinate=[200, 85])
        check("left_click", "APP button clicked 1" in app_lines())
        r = c.call("cursor_position", window_id=wid)
        check("cursor_position", r["content"][0]["text"] == "X=200, Y=85")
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
        check("scroll", "APP scroll 75" in app_lines())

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
            notes
            == [f"Window {wid} closed.", f"App exited: pid={window['pid']} code=0"],
        )


def test_start_app():
    with Client(log="start_app.log") as c:
        # Leaves a process behind in its group, for after the compositor exits
        c.call("start_app", program="sh", args=["-c", "sleep 123.25 & exit 0"])
        r = c.call("start_app", program="false")
        check("app that fails", r["structuredContent"]["exit"] == {"code": 1})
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
        check("scale 2: cursor_position", texts(r) == ["X=400, Y=170"])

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


def element_centre(tree, line_start):
    """The centre of the bounds on the tree's first line starting with `line_start`."""
    for line in tree.splitlines():
        if line.strip().startswith(line_start):
            x, y, w, h = map(int, re.search(r"\[(-?\d+), (-?\d+), (\d+), (\d+)\]", line).groups())
            return [x + w // 2, y + h // 2]
    return None


def test_accessibility():
    log = "accessibility.log"
    with Client(log=log) as c:
        wid = c.start_app("./gtk-test-app")["id"]
        r = c.call("accessibility_tree", window_id=wid)
        tree = texts(r)[0]
        check(
            "GTK 3: tree with the button's bounds",
            'push button "Click me" [0, 69, 400, 34]' in tree,
        )
        check("GTK 3: rows out of view are left out", '"Row 6"' in tree and '"Row 7"' not in tree)
        # The tree's bounds work without taking a screenshot first
        r = c.call("left_click", window_id=wid, coordinate=element_centre(tree, 'push button "Click me"'))
        with open(log) as f:
            check("GTK 3: click at the button's centre", not r.get("isError") and "APP button clicked 1" in f.read())

        r = c.call("start_app", program="./chromium.sh", args=["--force-renderer-accessibility"])
        cid = r["structuredContent"]["window"]["id"]
        r = c.call("accessibility_tree", window_id=cid)
        tree = texts(r)[0]
        check("Chromium: tree with the page", 'document web "ready"' in tree and "entry [8, 31, " in tree)
        c.call("left_click", window_id=cid, coordinate=element_centre(tree, "entry"))
        c.call("type", window_id=cid, text="tree")
        r = c.call("accessibility_tree", window_id=cid)
        check("Chromium: entry value", 'entry [8, 31, 308, 24] value="tree" focused' in texts(r)[0])

    with Client(log="accessibility-scale.log", args=["--scale", "2"]) as c:
        wid = c.start_app("./gtk-test-app")["id"]
        r = c.call("accessibility_tree", window_id=wid)
        check(
            "scale 2: bounds in screenshot pixels",
            'push button "Click me" [0, 138, 800, 68]' in texts(r)[0],
        )


def dialog_note(result):
    """The ID and window of the file dialog a note in a result announces."""
    for text in texts(result):
        m = re.search(r"File dialog (\d+) opened by window (\d+)", text)
        if m:
            return int(m.group(1)), int(m.group(2))
    return None, None


def wait_for_dialog(c, result):
    """The ID and window of the file dialog that `result` or a later note announces.

    GTK asks the portal only after a few D-Bus round trips, which settling
    doesn't wait for, so the note can come with a later call."""
    for _ in range(20):
        did, window = dialog_note(result)
        if did is not None:
            return did, window
        result = c.call("wait", duration=0.25)
    return None, None


def test_portal():
    here = os.path.dirname(os.path.abspath(__file__))
    log = "portal.log"
    with Client(log=log) as c:
        wid = c.start_app("./gtk-test-app")["id"]
        did, window = wait_for_dialog(c, c.call("key", window_id=wid, text="F3"))
        check("GTK 3: F3 opens a file dialog through the portal", did is not None)
        check("GTK 3: the note names the window", window == wid)

        r = c.call("answer_file_dialog", dialog_id=did, paths=["relative.txt"])
        check("relative path is an error", r.get("isError"))
        r = c.call("answer_file_dialog", dialog_id=did, paths=[f"{here}/no-such-file"])
        check("missing file is an error", r.get("isError"))
        c.call("answer_file_dialog", dialog_id=did, paths=[f"{here}/test-page.html"])
        with open(log) as f:
            chosen = f"APP file chosen {here}/test-page.html"
            check("GTK 3: the app gets the file", chosen in f.read())
        did, _ = wait_for_dialog(c, c.call("key", window_id=wid, text="F3"))
        c.call("answer_file_dialog", dialog_id=did)
        with open(log) as f:
            check("GTK 3: cancelling", "APP file dialog cancelled" in f.read())

        r = c.call("start_app", program="./chromium.sh")
        cid = r["structuredContent"]["window"]["id"]
        did, window = wait_for_dialog(c, c.call("key", window_id=cid, text="F3"))
        check("Chromium: F3 opens a file dialog through the portal", did is not None)
        check("Chromium: the note names the window", window == cid)
        c.call(
            "answer_file_dialog",
            dialog_id=did,
            paths=[f"{here}/test-page.html", f"{here}/gtk-test-app.c"],
        )
        title = next(w["title"] for w in c.windows() if w["id"] == cid)
        check(
            f"Chromium: the page gets both files ({title[-40:]})",
            title.endswith("file=test-page.html,gtk-test-app.c"),
        )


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
    "accessibility": test_accessibility,
    "portal": test_portal,
}

for name in sys.argv[1:] or TESTS:
    print(name)
    TESTS[name]()
print(f"{check.failures} failures")
sys.exit(1 if check.failures else 0)
