#!/usr/bin/python3
"""Exercise the native install under xvfb-run and dbus-run-session."""

import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

APP_ID = "io.github.lucenx9.Oxilift"
DESKTOP_ID = f"{APP_ID}.desktop"
APPIMAGE_MIME = "application/vnd.appimage"


def wait_for(predicate, description):
    deadline = time.monotonic() + 15
    while not predicate():
        if time.monotonic() >= deadline:
            raise RuntimeError(f"Timed out waiting for {description}")
        time.sleep(0.1)


def isolate_desktop(root, prefix):
    for kind in ("CACHE", "CONFIG", "DATA", "STATE"):
        directory = root / kind.lower()
        directory.mkdir(mode=0o700)
        os.environ[f"XDG_{kind}_HOME"] = str(directory)
    runtime = root / "runtime"
    runtime.mkdir(mode=0o700)
    os.environ["XDG_RUNTIME_DIR"] = str(runtime)
    os.environ["XDG_DATA_DIRS"] = f"{prefix / 'share'}:/usr/share"
    os.environ["GDK_BACKEND"] = "x11"
    os.environ["GTK_A11Y"] = "atspi"
    os.environ["LC_ALL"] = "C.UTF-8"
    config = root / "config" / "oxilift"
    config.mkdir()
    (config / "config.toml").write_text(
        f"[storage]\napps_dir = {json.dumps(str(root / 'Café Applications'), ensure_ascii=False)}\n",
        encoding="utf-8",
    )


def accessibles(node):
    if node is not None:
        yield node
        for index in range(node.get_child_count()):
            yield from accessibles(node.get_child_at_index(index))


def accessible_names(node, role=None):
    items = accessibles(node)
    if role is not None:
        items = filter(lambda item: item.get_role() == role, items)
    return (item.get_name() for item in items)


def check_settings_search(desktop):
    search = next(item for item in accessibles(desktop) if item.get_name() == "Search settings")
    search.get_editable_text_iface().set_text_contents("CAFE\u0301")
    wait_for(
        lambda: "Export report…" not in accessible_names(desktop),
        "the Settings search to hide unrelated rows",
    )
    if "Default folder" not in accessible_names(desktop):
        raise RuntimeError("The Settings search missed the folder with a canonically equivalent name")


def check_settings_navigation(window):
    import gi

    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi

    def resize(height):
        subprocess.run(["xdotool", "windowsize", "--sync", window, "1920", str(height)], check=True)

    desktop = Atspi.get_desktop(0)

    def navigation_visible():
        return "Settings sections" in accessible_names(desktop)

    resize(1034)
    subprocess.run(["xdotool", "windowfocus", window, "key", "ctrl+comma"], check=True)
    wait_for(
        lambda: "Export report…" in accessible_names(desktop, Atspi.Role.PUSH_BUTTON),
        "the Settings export button's accessible name",
    )
    if navigation_visible():
        raise RuntimeError("Settings sections list is visible at 1920×1034")
    resize(560)
    wait_for(navigation_visible, "the list when Settings scrolls")
    resize(1034)
    wait_for(lambda: not navigation_visible(), "the list to disappear")
    check_settings_search(desktop)


def launch_native(handler):
    from gi.repository import Gio, GLib

    if not handler.launch([], None):
        raise RuntimeError("GIO could not launch the native installation")
    window = subprocess.check_output(
        ["xdotool", "search", "--sync", "--onlyvisible", "--name", "^Oxilift$"],
        text=True,
        timeout=15,
    ).splitlines()[0]
    check_settings_navigation(window)
    subprocess.run(["xdotool", "key", "ctrl+q"], check=True)
    bus = Gio.DBusProxy.new_for_bus_sync(
        Gio.BusType.SESSION, Gio.DBusProxyFlags.NONE, None,
        "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", None,
    )
    name = GLib.Variant("(s)", (APP_ID,))

    def app_closed():
        reply = bus.call_sync("NameHasOwner", name, Gio.DBusCallFlags.NONE, 1000, None)
        return not reply.unpack()[0]

    wait_for(app_closed, "Oxilift to quit")


def check_file_argument(root, prefix, handler):
    from gi.repository import Gio

    # Swap in a harmless recorder to check the exact file argument GIO delivers.
    recorder = root / "record-arguments"
    recorder.write_text('#!/bin/sh\nprintf "%s\\0" "$@" > "$OXILIFT_SMOKE_ARGS"\n', encoding="utf-8")
    recorder.chmod(0o755)
    recorder.replace(prefix / "bin" / "oxilift")
    capture = root / "arguments"
    os.environ["OXILIFT_SMOKE_ARGS"] = str(capture)
    image = root / "My 100% App.AppImage"
    image.touch()
    if not handler.launch([Gio.File.new_for_path(str(image))], None):
        raise RuntimeError("GIO could not launch the handler with a file")
    wait_for(lambda: capture.is_file() and capture.stat().st_size > 0, "the file argument")
    if capture.read_bytes() != os.fsencode(image) + b"\x00":
        raise RuntimeError("The desktop entry did not forward one exact file path")


def exercise_install(root):
    prefix = root / "native 100%"
    subprocess.run(["build-aux/install.sh", prefix], check=True)
    desktop = prefix / "share" / "applications" / DESKTOP_ID
    subprocess.run(["desktop-file-validate", desktop], check=True)
    isolate_desktop(root, prefix)

    # Gio reads the XDG directories when it looks up the desktop entry.
    from gi.repository import Gio

    handler = Gio.DesktopAppInfo.new(DESKTOP_ID)
    if handler is None or handler.get_filename() != str(desktop):
        raise RuntimeError("GIO could not load the native desktop entry")
    if DESKTOP_ID not in {app.get_id() for app in Gio.AppInfo.get_all_for_type(APPIMAGE_MIME)}:
        raise RuntimeError("The native install is missing from AppImage Open With")
    launch_native(handler)
    check_file_argument(root, prefix, handler)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="oxilift-native-") as temporary:
        exercise_install(Path(temporary))
    print("Native desktop launch, Settings navigation, AppImage handler and file forwarding passed.")
