import sys

import gi

gi.require_version("Gtk", "4.0")
from gi.repository import Gtk

token = "viwm-primary-selection"
source = sys.argv[1] == "source"
app = Gtk.Application(application_id=f"test.viwm.Primary{sys.argv[1].title()}")


def activate(application):
    window = Gtk.ApplicationWindow(application=application, decorated=False)
    box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
    entry = Gtk.Entry()
    entry.set_size_request(300, 52)
    entry.set_hexpand(True)
    box.append(entry)
    # Prevent implicit selection of the source text until the test presses Ctrl+A.
    idle_target = Gtk.Button(label="Idle")
    box.append(idle_target)
    window.set_child(box)
    if source:
        entry.set_text(token)
    else:
        def report(widget):
            value = widget.get_text()
            if value == token:
                print("PASTED", flush=True)
            if value == "default-marker":
                print("DEFAULT_MARKER", flush=True)

        entry.connect("changed", report)
    window.set_focus(idle_target)
    window.present()


app.connect("activate", activate)
app.run([])
