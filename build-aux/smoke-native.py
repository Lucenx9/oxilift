#!/usr/bin/python3
"""Exercise the native install under xvfb-run and dbus-run-session."""

import fcntl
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
    while not (result := predicate()):
        if time.monotonic() >= deadline:
            raise RuntimeError(f"Timed out waiting for {description}")
        time.sleep(0.1)
    return result


def wait_for_accessible(predicate, description):
    from gi.repository import GLib

    def probe():
        try:
            return predicate()
        except GLib.Error as error:
            # A redraw can remove an accessible while AT-SPI is reading it.
            missing_accessible = 'No such interface “org.a11y.atspi.Accessible”'
            if error.domain == "atspi_error" and error.message.startswith(missing_accessible):
                return False
            raise

    return wait_for(probe, description)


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
    os.environ["LANGUAGE"] = "en"
    config = root / "config" / "oxilift"
    config.mkdir()
    (config / "config.toml").write_text(
        f"[storage]\napps_dir = {json.dumps(str(root / 'Café Applications'), ensure_ascii=False)}\n"
        # Keep the footer stable while the smoke test uses it as a click target.
        '[updates]\ncheck = "never"\n',
        encoding="utf-8",
    )
    # Give the Updates page two identically labeled source actions.
    library = root / "data" / "oxilift"
    library.mkdir()
    (library / "library.json").write_text(
        json.dumps([
            {
                "id": name.lower(), "name": name, "path": str(root / f"{name}.AppImage"),
                "version": "v0.11.3",
                "kind": "Type2", "arch": "X86_64", "size": 0, "sha256": "",
                "categories": [], "mime_types": [], "self_updating": False,
                "signature": {"signed": False, "has_key": False},
                "settings": {"launch": {"env": [["OXILIFT_SMOKE", "1"]]}} if name == "Second" else {},
                "versions": [], "installed_at": 0,
            }
            for name in ("First", "Second")
        ]),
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


def wait_for_bounds(item, atspi):
    def allocated_bounds():
        bounds = item.get_extents(atspi.CoordType.WINDOW)
        if bounds.width > 0 and bounds.height > 0:
            return bounds

    return wait_for(allocated_bounds, f"the layout of {item.get_name()!r}")


def check_running_status(window, desktop, atspi):
    image = Path(os.environ["XDG_DATA_HOME"]).parent / "First.AppImage"
    search = library_search(desktop, atspi)
    tab_to(named_button(desktop, atspi, "Locate AppImage for First"), desktop, atspi)
    image.touch()
    # Let the file monitor finish refreshing the row before F5 triggers another refresh.
    named_button(desktop, atspi, "Launch First")
    wait_for(lambda: has_focus(search, atspi), "focus to return to search when Launch replaces Locate")

    running = subprocess.Popen(["sleep", "30"], env={**os.environ, "APPIMAGE": str(image)})
    try:
        subprocess.run(["xdotool", "key", "F5"], check=True)
        wait_for_accessible(lambda: "Running" in accessible_names(desktop, atspi.Role.LABEL),
                            "the Library to show First as running")
        activate_button(desktop, atspi, "Details for First")
        versions = named_control(desktop, "Versions 1", atspi.Role.PAGE_TAB)
        click_accessible(window, versions, atspi)
        wait_for_accessible(lambda: "In use" in accessible_names(desktop, atspi.Role.LABEL),
                            "the Details version to show First as in use")
        launch = named_button(desktop, atspi, "Launch")
        tab_to(launch, desktop, atspi)
    finally:
        running.terminate()
        running.wait(timeout=5)
    wait_for_accessible(lambda: "In use" not in accessible_names(desktop, atspi.Role.LABEL),
                        "the Details version to stop showing First as in use")
    wait_for(lambda: has_focus(launch, atspi), "Launch to keep keyboard focus when First exits")

    image.unlink()
    locate = named_button(desktop, atspi, "Locate AppImage…")
    wait_for(lambda: has_focus(versions, atspi), "focus to return to Versions when Launch disappears")
    tab_to(locate, desktop, atspi)
    image.touch()
    named_button(desktop, atspi, "Launch")
    wait_for(lambda: has_focus(versions, atspi), "focus to return to Versions when Locate disappears")
    subprocess.run(["xdotool", "key", "Escape"], check=True)
    library_search(desktop, atspi)
    wait_for_accessible(lambda: "Running" not in accessible_names(desktop, atspi.Role.LABEL),
                        "the Library to stop showing First as running after it exits")
    image.unlink()


def click_accessible(window, item, atspi):
    bounds = wait_for_bounds(item, atspi)
    subprocess.run(
        ["xdotool", "mousemove", "--window", window, str(bounds.x + bounds.width // 2),
         str(bounds.y + bounds.height // 2), "click", "1"],
        check=True,
    )


def has_focus(item, atspi):
    return item.get_state_set().contains(atspi.StateType.FOCUSED)


def search_text(search, atspi):
    return atspi.Text.get_text(search, 0, atspi.Text.get_character_count(search))


def library_search(desktop, atspi):
    def visible_entry():
        fields = [
            item for item in accessibles(desktop)
            if item.get_name() == "Search apps"
            and item.get_state_set().contains(atspi.StateType.SHOWING)
        ]
        if len(fields) == 1:
            return fields[0]

    return wait_for(visible_entry, "one visible Library search field before using a shortcut")


def check_library_search(window, desktop, atspi, query):
    search = library_search(desktop, atspi)
    subprocess.run(["xdotool", "key", "ctrl+k"], check=True)
    status = next(item for item in accessibles(desktop) if item.get_name() == "Not checked yet")
    wait_for(lambda: has_focus(search, atspi), "Ctrl+K to focus the Library search")
    subprocess.run(["xdotool", "key", "ctrl+a", "type", query], check=True)
    wait_for(lambda: search_text(search, atspi) == query, "the typed Library search query")
    click_accessible(window, status, atspi)
    wait_for(lambda: not has_focus(search, atspi), "the Library search to lose focus on click")
    if search_text(search, atspi) != query:
        raise RuntimeError("The Library search lost its query")
    subprocess.run(["xdotool", "key", "ctrl+k"], check=True)
    wait_for(lambda: has_focus(search, atspi), "Ctrl+K to refocus the Library search")
    subprocess.run(["xdotool", "key", "Tab"], check=True)
    wait_for(lambda: not has_focus(search, atspi), "Tab to leave the Library search")


def check_search_edges(window, search, atspi):
    for edge in ("search icon", "Ctrl K badge"):
        subprocess.run(["xdotool", "key", "Tab"], check=True)
        wait_for(lambda: not has_focus(search, atspi), "Tab to leave the empty Library search")
        # The decorative Ctrl K label is hidden from AT-SPI, but its slot has bounds.
        if edge == "Ctrl K badge":
            bounds = wait_for_bounds(search.get_parent().get_child_at_index(1), atspi)
            x = bounds.x + 3 * bounds.width // 4
        else:
            bounds = wait_for_bounds(search, atspi)
            x = bounds.x + bounds.height
        subprocess.run(
            ["xdotool", "mousemove", "--window", window, str(x),
             str(bounds.y + 3 * bounds.height // 4), "click", "1"],
            check=True,
        )
        wait_for(lambda: has_focus(search, atspi), f"clicking the {edge} to focus Library search")


def check_settings_search(window, desktop, atspi):
    search = next(item for item in accessibles(desktop) if item.get_name() == "Search settings")
    subprocess.run(["xdotool", "key", "ctrl+k"], check=True)
    wait_for(lambda: has_focus(search, atspi), "Ctrl+K to focus the Settings search")
    search.get_editable_text_iface().set_text_contents("CAFE\u0301")
    folder = wait_for(
        lambda: next((item for item in accessibles(desktop) if item.get_name() == "Default folder"), None),
        "the Settings search to find the folder in another category by a canonically equivalent name",
    )
    click_accessible(window, folder, atspi)
    wait_for(lambda: not has_focus(search, atspi), "the Settings search to lose focus on click")
    if search_text(search, atspi) != "CAFE\u0301" or "Export report…" in accessible_names(desktop):
        raise RuntimeError("The Settings search lost its query or filter")
    subprocess.run(["xdotool", "key", "Escape"], check=True)
    wait_for(
        lambda: "Export report…" in accessible_names(desktop),
        "Escape to clear the search and restore the active category",
    )
    subprocess.run(["xdotool", "type", "metered"], check=True)
    wait_for(
        lambda: "Skip on metered connections" in accessible_names(desktop),
        "typing to restart the Settings search after focus was cleared",
    )
    subprocess.run(["xdotool", "key", "Escape"], check=True)
    wait_for(lambda: "Export report…" in accessible_names(desktop), "the category after type-to-search")

    subprocess.run(["xdotool", "key", "ctrl+k"], check=True)
    wait_for(lambda: has_focus(search, atspi), "Ctrl+K to focus Settings search again")
    search.get_editable_text_iface().set_text_contents("watch folders")
    add = wait_for(
        lambda: next((item for item in accessibles(desktop)
                      if item.get_name() == "Add…" and item.get_role() == atspi.Role.PUSH_BUTTON), None),
        "the Add button for the empty watch folder list",
    )
    tab_to(add, desktop, atspi)
    subprocess.run(["xdotool", "key", "Escape"], check=True)
    wait_for(lambda: "Export report…" in accessible_names(desktop), "the category after watch folder search")


def resize_window(window, width, height):
    subprocess.run(["xdotool", "windowsize", "--sync", window, str(width), str(height)], check=True)


def click_named(window, desktop, atspi, name):
    item = wait_for(
        lambda: next((item for item in accessibles(desktop) if item.get_name() == name), None),
        f"the {name} control",
    )
    click_accessible(window, item, atspi)


def named_control(desktop, name, role):
    return wait_for_accessible(
        lambda: next((item for item in accessibles(desktop)
                      if item.get_name() == name and item.get_role() == role), None),
        f"the {name} control",
    )


def check_sidebar_label(desktop, atspi, name):
    label = named_control(desktop, name, atspi.Role.LABEL)
    row = wait_for_bounds(label.get_parent(), atspi)
    bounds = wait_for_bounds(label, atspi)
    leading = bounds.x - row.x
    trailing = row.x + row.width - bounds.x - bounds.width
    first_line = atspi.Text.get_string_at_offset(label, 0, atspi.TextGranularity.LINE)
    if first_line.end_offset < len(name) or trailing >= leading:
        raise RuntimeError(
            f"The sidebar label {name!r} wraps or leaves row width unused. "
            f"Label bounds: {(bounds.x, bounds.y, bounds.width, bounds.height)}. "
            f"Row bounds: {(row.x, row.y, row.width, row.height)}. "
            f"Leading space: {leading}px. Trailing space: {trailing}px. "
            f"First line: {first_line.end_offset} of {len(name)} characters."
        )


def named_button(desktop, atspi, name):
    return named_control(desktop, name, atspi.Role.PUSH_BUTTON)


def activate_button(desktop, atspi, name):
    button = named_button(desktop, atspi, name)
    if not button.get_action_iface().do_action(0):
        raise RuntimeError(f"Could not activate the {name} button")


def check_settings_license(window, desktop, atspi):
    click_named(window, desktop, atspi, "About Oxilift")
    activate_button(desktop, atspi, "View license")
    wait_for(
        lambda: "Oxilift license" in accessible_names(desktop, atspi.Role.TEXT),
        "the license reader",
    )
    subprocess.run(["xdotool", "key", "alt+Left", "type", "metered"], check=True)
    subprocess.run(["xdotool", "key", "Escape"], check=True)
    wait_for(
        lambda: "Oxilift license" not in accessible_names(desktop, atspi.Role.TEXT),
        "Escape to close the license reader",
    )
    wait_for(
        lambda: "View license" in accessible_names(desktop, atspi.Role.PUSH_BUTTON),
        "the same Settings category after the license dialog closes",
    )


def check_settings_navigation(window, desktop, atspi):
    resize_window(window, 1920, 1034)
    subprocess.run(["xdotool", "key", "ctrl+comma"], check=True)
    wait_for(lambda: "Default folder" in accessible_names(desktop), "the Storage category")
    check_sidebar_label(desktop, atspi, "Appearance")
    click_named(window, desktop, atspi, "Updates")
    wait_for(lambda: "Check automatically" in accessible_names(desktop), "the Updates category")
    if "Default folder" in accessible_names(desktop):
        raise RuntimeError("The inactive Settings category is still accessible")
    check_settings_license(window, desktop, atspi)
    click_named(window, desktop, atspi, "Advanced & diagnostics")
    wait_for(
        lambda: "Export report…" in accessible_names(desktop, atspi.Role.PUSH_BUTTON),
        "the Settings export button's accessible name",
    )
    check_settings_search(window, desktop, atspi)

    resize_window(window, 640, 480)
    activate_button(desktop, atspi, "All categories")
    wait_for(lambda: "Export report…" not in accessible_names(desktop), "the compact category list")
    resize_window(window, 1920, 1034)
    wait_for(lambda: "Export report…" in accessible_names(desktop), "the category in the wide layout")
    resize_window(window, 640, 480)
    activate_button(desktop, atspi, "All categories")
    wait_for(lambda: "Export report…" not in accessible_names(desktop), "the category list after resizing")
    click_named(window, desktop, atspi, "Appearance")
    wait_for(lambda: "Density" in accessible_names(desktop), "the compact Appearance category")
    resize_window(window, 1920, 1034)
    wait_for(lambda: "All categories" not in accessible_names(desktop), "the wide Settings layout")
    if "Density" not in accessible_names(desktop):
        raise RuntimeError("Resizing lost the active Settings category")


def check_return_to_library(desktop, atspi):
    subprocess.run(["xdotool", "key", "Escape", "ctrl+k"], check=True)
    search = wait_for(
        lambda: next((item for item in accessibles(desktop) if item.get_name() == "Search apps"), None),
        "the Library search field after leaving Settings",
    )
    wait_for(lambda: has_focus(search, atspi), "the Library search to regain keyboard input")
    subprocess.run(["xdotool", "key", "ctrl+a", "type", "after settings"], check=True)
    wait_for(lambda: search_text(search, atspi) == "after settings", "typing in the Library search")


def check_launch_options_focus(desktop, atspi):
    activate_button(desktop, atspi, "Details for Second")
    wait_for(
        lambda: any(label.startswith("v0.11.3  ·  x86_64") for label in accessible_names(desktop)),
        "the Details header to show the existing version prefix once",
    )
    wait_for(
        lambda: "Versions 1" in accessible_names(desktop, atspi.Role.PAGE_TAB),
        "the Versions tab to expose its count in its accessible name",
    )
    edit = named_button(desktop, atspi, "Launch options")
    wait_for_bounds(edit, atspi)
    tab_to(edit, desktop, atspi)
    subprocess.run(["xdotool", "key", "Return"], check=True)
    arguments = wait_for(
        lambda: next((item for item in accessibles(desktop)
                      if item.get_name() == "Arguments" and item.get_role() == atspi.Role.TEXT), None),
        "the launch arguments field",
    )
    subprocess.run(["xdotool", "type", "--", "--example"], check=True)
    wait_for(lambda: search_text(arguments, atspi) == "--example", "typing directly in launch arguments")


def check_remove_focus(window, desktop, atspi):
    click_named(window, desktop, atspi, "Files & data")
    tab_to(named_button(desktop, atspi, "Remove…"), desktop, atspi)
    subprocess.run(["xdotool", "key", "ctrl+comma"], check=True)
    wait_for(lambda: "Search settings" in accessible_names(desktop), "Settings to open")
    subprocess.run(["xdotool", "key", "Escape"], check=True)
    wait_for(lambda: has_focus(named_button(desktop, atspi, "Remove…"), atspi),
             "Remove to regain focus after leaving Settings")
    click_named(window, desktop, atspi, "Launch options")


def update_source_button(desktop, atspi, app_name):
    row = next(
        (item for item in accessibles(desktop)
         if item.get_role() == atspi.Role.LIST_ITEM and app_name in accessible_names(item)),
        None,
    )
    return next(
        (item for item in accessibles(row)
         if item.get_role() == atspi.Role.PUSH_BUTTON
         and item.get_name() == "Set source…"
         and item.get_state_set().contains(atspi.StateType.SHOWING)),
        None,
    )


def tab_to(button, desktop, atspi):
    def focused():
        return next((item for item in accessibles(desktop) if has_focus(item, atspi)), None)

    for _ in range(32):
        if has_focus(button, atspi):
            return
        previous = focused()
        subprocess.run(["xdotool", "key", "Tab"], check=True)
        wait_for(
            lambda: (current := focused()) is not None and current != previous,
            "Tab to move keyboard focus",
        )
    if has_focus(button, atspi):
        return
    raise RuntimeError(f"Tab could not reach {button.get_name()!r}")


def check_update_source_focus(window, desktop, atspi):
    click_named(window, desktop, atspi, "Updates")

    def source_for_second_app():
        return update_source_button(desktop, atspi, "Second")

    button = wait_for(source_for_second_app, "the second app's update source button")
    tab_to(button, desktop, atspi)
    subprocess.run(["xdotool", "key", "F5"], check=True)
    wait_for(
        lambda: not button.get_state_set().contains(atspi.StateType.SHOWING),
        "the old source button to be removed",
    )
    replacement = wait_for(source_for_second_app, "the rebuilt source button")
    wait_for(
        lambda: has_focus(replacement, atspi),
        "focus to remain on the second app's source after reloading the library",
    )
    subprocess.run(["xdotool", "key", "Return"], check=True)
    wait_for(lambda: "Update string" in accessible_names(desktop), "Enter to open the focused source")
    subprocess.run(["xdotool", "key", "Escape"], check=True)
    wait_for(
        lambda: "Update string" not in accessible_names(desktop),
        "Escape to close the update source dialog",
    )


def oxilift_window():
    return subprocess.check_output(
        ["xdotool", "search", "--sync", "--onlyvisible", "--name", "^Oxilift$"],
        text=True,
        timeout=15,
    ).splitlines()[0]


def check_menu_status(desktop, atspi):
    def first_has_status(status):
        return any(
            {"First", status} <= set(accessible_names(row, atspi.Role.LABEL))
            for row in accessibles(desktop)
            if row.get_role() == atspi.Role.TABLE_ROW
        )

    wait_for_accessible(lambda: first_has_status("Outside app menu"), "First outside the app menu")
    directory = Path(os.environ["XDG_DATA_HOME"]) / "applications"
    directory.mkdir(exist_ok=True)
    entry = directory / "oxilift-first.desktop"
    entry.write_text("[Desktop Entry]\nType=Application\nName=First\nExec=/usr/bin/true\n", encoding="utf-8")
    wait_for_accessible(lambda: first_has_status("In app menu"), "First to detect the new menu entry")
    entry.unlink()
    wait_for_accessible(lambda: first_has_status("Outside app menu"), "First to detect the removed menu entry")


def launch_native(handler):
    import gi

    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi, Gio, GLib

    if not handler.launch([], None):
        raise RuntimeError("GIO could not launch the native installation")
    window = oxilift_window()
    desktop = Atspi.get_desktop(0)
    subprocess.run(["xdotool", "windowfocus", "--sync", window], check=True)
    check_running_status(window, desktop, Atspi)
    resize_window(window, 640, 480)
    check_library_search(window, desktop, Atspi, "compact")
    subprocess.run(["xdotool", "key", "ctrl+f"], check=True)
    search = library_search(desktop, Atspi)
    wait_for(lambda: has_focus(search, Atspi), "Ctrl+F to focus the compact Library search")
    resize_window(window, 1920, 1034)
    wait_for(
        lambda: search.get_extents(Atspi.CoordType.WINDOW).width > 640
        and has_focus(search, Atspi),
        "the same focused Library search in the wide layout",
    )
    subprocess.run(["xdotool", "key", "End", "type", "x"], check=True)
    wait_for(
        lambda: search_text(search, Atspi) == "compactx",
        "the same Library search receiving input after widening",
    )
    subprocess.run(["xdotool", "key", "Escape"], check=True)
    wait_for(lambda: not search_text(search, Atspi), "Escape to clear the Library search")
    check_search_edges(window, search, Atspi)
    check_menu_status(desktop, Atspi)
    check_library_search(window, desktop, Atspi, "oxilift")
    check_settings_navigation(window, desktop, Atspi)
    check_return_to_library(desktop, Atspi)
    subprocess.run(["xdotool", "key", "Escape"], check=True)
    wait_for(lambda: not search_text(search, Atspi), "the Library search to clear before opening Details")
    check_launch_options_focus(desktop, Atspi)
    check_remove_focus(window, desktop, Atspi)
    check_language_switch(window, desktop, Atspi)
    check_update_source_focus(window, desktop, Atspi)
    click_named(window, desktop, Atspi, "Import")
    check_sidebar_label(desktop, Atspi, "Install")
    if not handler.launch([Gio.File.new_for_uri("sftp://127.0.0.1/Remote.AppImage")], None):
        raise RuntimeError("GIO could not launch the handler with a remote file")
    wait_for(
        lambda: "Choose an AppImage stored on this device." in accessible_names(desktop, Atspi.Role.LABEL),
        "an explanation after opening a remote AppImage",
    )
    subprocess.run(["xdotool", "key", "ctrl+q"], check=True)
    wait_for_quit(Gio, GLib)
    # English was chosen explicitly. Reopen on an Italian desktop with the same config.
    context = Gio.AppLaunchContext()
    context.setenv("LANGUAGE", "it_IT:en")
    if not handler.launch([], context):
        raise RuntimeError("GIO could not relaunch Oxilift")
    window = oxilift_window()
    subprocess.run(["xdotool", "windowfocus", "--sync", window], check=True)
    wait_for(lambda: "Add AppImage" in accessible_names(desktop), "saved English after relaunch")
    subprocess.run(["xdotool", "key", "ctrl+comma"], check=True)
    click_named(window, desktop, Atspi, "Appearance")
    open_language_dropdown(desktop, Atspi, "Language")
    subprocess.run(["xdotool", "key", "Home", "Return"], check=True)
    wait_for(lambda: "Auto usa la lingua del sistema" in accessible_names(desktop),
             "Auto to return to the Italian desktop language")
    subprocess.run(["xdotool", "key", "ctrl+q"], check=True)
    wait_for_quit(Gio, GLib)


def check_library_filter_scrollbar(desktop, atspi):
    def below_chips():
        items = list(accessibles(desktop))
        chip = next((item for item in items if item.get_name() == "Ready to import"), None)
        if chip is None:
            return False
        bounds = chip.get_extents(atspi.CoordType.WINDOW)
        for item in items:
            if item.get_role() == atspi.Role.SCROLL_BAR:
                bar = item.get_extents(atspi.CoordType.WINDOW)
                if 0 < bar.height < bar.width and bar.y >= bounds.y + bounds.height:
                    return True
        return False

    wait_for_accessible(below_chips, "a horizontal scrollbar below the Library filters")


def check_large_text_library(handler):
    from gi.repository import Atspi, Gio, GLib

    settings = Path(os.environ["XDG_CONFIG_HOME"]) / "gtk-4.0"
    settings.mkdir()
    (settings / "settings.ini").write_text("[Settings]\ngtk-font-name=Sans 18\n", encoding="utf-8")
    if not handler.launch([], None):
        raise RuntimeError("GIO could not launch Oxilift with large text")
    window = oxilift_window()
    desktop = Atspi.get_desktop(0)
    resize_window(window, 640, 480)
    subprocess.run(["xdotool", "windowfocus", "--sync", window], check=True)
    wait_for(
        lambda: {"File missing", "Details for First"}.issubset(accessible_names(desktop))
        and "Status" not in accessible_names(desktop),
        "large-text Library status inline with the app name",
    )
    check_library_filter_scrollbar(desktop, Atspi)

    def second_row_fits():
        items = {item.get_name(): item for item in accessibles(desktop)
                 if item.get_name() in ("Details for Second", "Not checked yet")}
        if len(items) != 2:
            return False
        action = items["Details for Second"].get_extents(Atspi.CoordType.WINDOW)
        footer = items["Not checked yet"].get_extents(Atspi.CoordType.WINDOW)
        return action.height > 0 and 0 < action.y and action.y + action.height <= footer.y

    wait_for(second_row_fits, "the second Library row to fit above the footer")
    check_library_search(window, desktop, Atspi, "first")
    resize_window(window, 1100, 750)
    wait_for(lambda: "Status" in accessible_names(desktop), "the Library Status column at wide size")
    subprocess.run(["xdotool", "key", "ctrl+q"], check=True)
    wait_for_quit(Gio, GLib)


def wait_for_quit(Gio, GLib):
    bus = Gio.DBusProxy.new_for_bus_sync(
        Gio.BusType.SESSION, Gio.DBusProxyFlags.NONE, None,
        "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", None,
    )
    name = GLib.Variant("(s)", (APP_ID,))
    library_lock = Path(os.environ["XDG_DATA_HOME"]) / "oxilift/library.lock"

    def app_closed():
        reply = bus.call_sync("NameHasOwner", name, Gio.DBusCallFlags.NONE, 1000, None)
        if reply.unpack()[0]:
            return False
        # The bus name can go away while the previous writer still holds its lock.
        with library_lock.open("r+b") as lock:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                return False
            return True

    wait_for(app_closed, "Oxilift to quit")


def open_language_dropdown(desktop, atspi, title):
    dropdown = wait_for(
        lambda: next((item for item in accessibles(desktop)
                      if item.get_role() == atspi.Role.COMBO_BOX and item.get_name() == title), None),
        "the language dropdown",
    )
    toggle = next(item for item in accessibles(dropdown) if item.get_role() == atspi.Role.TOGGLE_BUTTON)
    if not toggle.get_action_iface().do_action(0):
        raise RuntimeError("Could not open the language dropdown")
    wait_for(lambda: {"Auto", "English", "Italiano"}.issubset(accessible_names(desktop)),
             "language choices in the open dropdown")


def check_language_switch(window, desktop, atspi):
    def choose(category, title, keys, translated):
        subprocess.run(["xdotool", "key", "ctrl+comma"], check=True)
        click_named(window, desktop, atspi, category)
        open_language_dropdown(desktop, atspi, title)
        subprocess.run(["xdotool", "key", *keys, "Return"], check=True)
        wait_for(lambda: translated in accessible_names(desktop), "Settings to change language in place")
        wait_for(lambda: any(has_focus(item, atspi) and item.get_name() in ("Language", "Lingua")
                             for item in accessibles(desktop)), "focus on the translated language dropdown")
        subprocess.run(["xdotool", "key", "Escape"], check=True)

    choose("Appearance", "Language", ["Home", "Down", "Down"], "Auto usa la lingua del sistema")
    draft = wait_for(lambda: next((item for item in accessibles(desktop)
                                   if item.get_name() == "Argomenti" and item.get_role() == atspi.Role.TEXT), None),
                     "the translated launch options editor")
    if search_text(draft, atspi) != "--example":
        raise RuntimeError("Changing language discarded the unsaved launch arguments")
    choose("Aspetto", "Lingua", ["Home", "Down"], "Auto follows the system language")
    subprocess.run(["xdotool", "key", "alt+Left"], check=True)
    library_search(desktop, atspi)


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


def check_user_install(root):
    home = root / "home"
    home.mkdir()
    prefix = home / ".local"
    data = root / "user-data"
    env = {
        **os.environ,
        "CARGO_HOME": os.environ.get("CARGO_HOME") or str(Path.home() / ".cargo"),
        "RUSTUP_HOME": os.environ.get("RUSTUP_HOME") or str(Path.home() / ".rustup"),
        "HOME": str(home),
        "XDG_DATA_HOME": str(data),
    }
    subprocess.run(["build-aux/install.sh", prefix, "--system-dwarfs"], env=env, check=True)
    desktop = data / "applications" / DESKTOP_ID
    subprocess.run(["desktop-file-validate", desktop], check=True)
    for path in [
        data / "icons" / "hicolor" / "scalable" / "apps" / f"{APP_ID}.svg",
        data / "metainfo" / f"{APP_ID}.metainfo.xml",
        prefix / "share" / "locale" / "it" / "LC_MESSAGES" / "oxilift.mo",
    ]:
        if not path.is_file():
            raise RuntimeError(f"The user install is missing {path}")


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
    check_large_text_library(handler)
    check_file_argument(root, prefix, handler)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="oxilift-native-") as temporary:
        root = Path(temporary)
        check_user_install(root)
        exercise_install(root)
    print("Native launch, search and update source focus, Settings navigation, AppImage handler and file forwarding passed.")
