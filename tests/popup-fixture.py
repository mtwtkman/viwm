"""A standalone Wayland GTK menu for the isolated nested test."""
import gi

gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, Gtk


def activate(app):
    window = Gtk.ApplicationWindow(application=app)
    window.set_title("viwm popup test")
    window.set_decorated(False)
    fixed = Gtk.Fixed()
    menu = Gtk.MenuButton(label="Open test menu")
    menu.set_size_request(130, 50)
    popover = Gtk.Popover(autohide=True)
    item = Gtk.Button(label="Select me")

    def select(_):
        print("SELECTED")
        popover.popdown()

    item.connect("clicked", select)
    popover.connect("closed", lambda _: print("CLOSED"))
    popover.set_child(item)
    menu.set_popover(popover)
    fixed.put(menu, 40, 80)

    def open_dialog(_):
        dialog = Gtk.Window(
            title="viwm transient test", transient_for=window,
            modal=True, decorated=False, application=app,
        )
        dialog.set_child(Gtk.Label(label="Close me with :q"))
        dialog.connect("close-request", lambda _: print("DIALOG CLOSED") or False)
        dialog.present()

    button = Gtk.Button(label="Open test dialog")
    button.set_size_request(130, 50)
    button.connect("clicked", open_dialog)
    fixed.put(button, 40, 160)

    def key_pressed(_controller, keyval, _keycode, _state):
        if keyval == Gdk.KEY_x:
            print("PARENT RECEIVED X")
        return False

    keys = Gtk.EventControllerKey()
    keys.connect("key-pressed", key_pressed)
    window.add_controller(keys)
    window.set_child(fixed)
    window.present()


app = Gtk.Application(application_id="org.example.viwm.PopupFixture")
app.connect("activate", activate)
app.run(None)
