"""Display a known cursor texture and hotspot over a real Wayland GTK client."""
import gi

gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, GLib, Gtk


def activate(app):
    window = Gtk.ApplicationWindow(application=app, decorated=False)
    button = Gtk.Button(label="Hide cursor")
    color = GLib.Bytes.new(bytes((255, 0, 255, 255)) * 16 * 16)
    texture = Gdk.MemoryTexture.new(16, 16, Gdk.MemoryFormat.R8G8B8A8, color, 64)
    button.set_cursor(Gdk.Cursor.new_from_texture(texture, 5, 7, None))
    button.connect("clicked", lambda widget: widget.set_cursor_from_name("none"))
    window.set_child(button)
    window.present()


app = Gtk.Application(application_id="test.viwm.Cursor")
app.connect("activate", activate)
app.run([])
