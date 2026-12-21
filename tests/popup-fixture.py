"""A standalone Wayland GTK menu for the isolated nested test."""
import gi

gi.require_version("Gtk", "4.0")
from gi.repository import Gtk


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
    window.set_child(fixed)
    window.present()


app = Gtk.Application(application_id="org.example.viwm.PopupFixture")
app.connect("activate", activate)
app.run(None)
