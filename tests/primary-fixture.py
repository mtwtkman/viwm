import sys

import gi

gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, Gtk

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
        keys = Gtk.EventControllerKey()
        keys.set_propagation_phase(Gtk.PropagationPhase.CAPTURE)

        def key_released(_controller, keyval, _keycode, state):
            if keyval == Gdk.KEY_a and state & Gdk.ModifierType.CONTROL_MASK:
                if entry.get_selection_bounds() == (0, len(token)):
                    # Wait for the display server to process the GTK selection.
                    # An earlier set_selection in the debug log is not a barrier.
                    window.get_display().sync()
                    print("SELECTED", flush=True)

        keys.connect("key-released", key_released)
        window.add_controller(keys)
    else:
        entry.connect(
            "changed",
            lambda widget: print("PASTED", flush=True) if widget.get_text() == token else None,
        )
    window.set_focus(idle_target)
    window.present()


app.connect("activate", activate)
app.run([])
