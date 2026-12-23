# viwm

A lightweight, Vim-inspired modal Wayland compositor written in Rust with Smithay.

viwm provides keyboard-driven tiling, independent tab pages, a built-in status
bar, and event-driven native rendering. Single-display native Wayland and
nested sessions are the default. Experimental native multi-monitor support
is opt-in; XWayland is outside its scope.

## Requirements

- Linux 5.3 or later.
- Native sessions: DRM/KMS, GBM, EGL/GLES, libinput, udev, libxkbcommon,
  Wayland, and a working libseat backend (seatd or logind/elogind).
- PulseAudio client library (libpulse); a running PulseAudio or PipeWire-Pulse
  server is optional for volume controls and status.
- Build from source: Rust/Cargo, a C toolchain, pkg-config, and the development
  packages for the libraries above.

Optional programs: foot (default terminal), fuzzel (application launcher),
Fcitx 5 and an input engine such as Mozc (IME), swaylock and swayidle
(lock/idle in native mode), and Fontconfig (font selection by family name).

## Installation and usage

Build from the repository root:

```sh
cargo build --release
install -Dm755 target/release/viwm ~/.local/bin/viwm
```

Ensure `~/.local/bin` is on your `PATH`. Alternatively, download the single x86-64 glibc executable from
[GitHub Releases](https://github.com/mtwtkman/viwm/releases) and run
`chmod +x viwm-x86_64-linux-glibc`.

From a local TTY as a regular user with a valid `XDG_RUNTIME_DIR`:

```sh
viwm --native -c foot
```

For a session with Fcitx 5 and an optional Caps Lock-to-Ctrl mapping:

```sh
XKB_DEFAULT_OPTIONS=ctrl:nocaps dbus-run-session -- viwm --native --ime fcitx5 -c foot
```

Omit `dbus-run-session --` if a session bus already exists. To run nested inside
an existing graphical session, omit `--native`.

| Option | Purpose |
| --- | --- |
| `-c PROGRAM` | Startup client (default: `foot`) |
| `--config PATH` | Override the startup configuration |
| `--startup PATH` | Override the session init executable |
| `--no-startup` | Skip session init |
| `--ime PROGRAM` | Start a dedicated input method |
| `--xkb-file PATH` | Load a complete XKB keymap |
| `--retain-clipboard` | Retain up to 128 KiB of clipboard text in RAM; cleared on lock |
| `--version` | Print the version |

### Controls

Insert mode forwards input to applications; Normal mode controls windows.
Commands begin with `:` in Normal or `Super+:` in Insert, run with Enter,
and cancel with Esc (or Backspace on an empty command).

| Key | Action |
| --- | --- |
| `Super+Esc` / `Super+[` | Enter Normal |
| `i` | Return to Insert |
| `hjkl` | Focus a neighboring window (Normal) |
| `Super+w`, then `hjkl` | Focus without switching to Normal |
| `Shift+hjkl` | Swap windows (Normal) |
| `+` / `-`, `>` / `<` | Resize height or width (Normal) |
| `Super+w`, then `=` | Equalize splits |
| `s` / `v` | Select the next top/bottom or side-by-side split (Normal) |
| `t`, `gt` / `gT`, `Shift+t` | Create, cycle, or close an empty tab (Normal) |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Move the focused window to the next/previous tab (Normal) |
| `f` | Toggle fullscreen (Normal) |
| `Alt+Space` | Launch an app via fuzzel (same as `:app`) |
| `Super+Enter` | Reopen the startup client (native) |
| `Ctrl+Alt+F1–F12` | Switch TTY (native) |
| `Super+Shift+e` | Exit viwm |

| Command | Action |
| --- | --- |
| `:app` | Launch an app via fuzzel with automatic placement |
| `:sp` / `:vsp` | Launch in a top/bottom or side-by-side split |
| `:tab` | Launch in a new tab |
| `:q` | Close the focused window |
| `:exit` | Exit viwm |

## Configuration

viwm reads `$XDG_CONFIG_HOME/viwm/config` (default
`~/.config/viwm/config`) once at startup. All entries are optional.

```ini
# Default native output mode
multi_monitor = false

# Default appearance
font = builtin                  # or Hack Nerd Font Mono
font_size = 8
toolbar_height = 24

insert_background = #202B43
normal_background = #314533
command_background = #4A3753
insert_foreground = #EFF2F6
normal_foreground = #EFF2F6
command_foreground = #EFF2F6
```

Use an installed font family (requires `fc-match`) or an absolute TTF/OTF
file path. Sizes are in pixels: 8–32 for the font, 12–64 for the toolbar,
with at least four pixels of vertical padding. Colors use `#RRGGBB`.
Restart viwm to apply changes.

### Native multi-monitor (experimental)

Set `multi_monitor = true` before launching `viwm --native` with displays
connected to the same GPU. Usable connected outputs are arranged from left
to right at their native resolutions. Each monitor has independent tiling,
tabs, fullscreen state and a toolbar. Directional focus and window movement
can cross monitor edges; launchers target the active monitor.

The default `false` retains the single-output DRM selection path. Live
hotplug, manual positioning, mirroring, fractional scale and multiple GPUs
are not yet supported. Two-output WM and lock behavior is exercised in
nested CI; native DRM/KMS hardware validation is a separate requirement.

### Session initialization

Create `$XDG_CONFIG_HOME/viwm/init` (default `~/.config/viwm/init`):

```sh
#!/bin/sh

dbus-update-activation-environment WAYLAND_DISPLAY XDG_CURRENT_DESKTOP XDG_SESSION_TYPE

# Start optional services only if not already running:
# pipewire &
# swayidle -w &
```

```sh
chmod +x ~/.config/viwm/init
```

The executable runs asynchronously once per desktop session. Set compositor
and application environment variables before launching viwm, not in init.
Use `--ime` for Fcitx 5 rather than starting it in init.

---

Based in part on Smithay's Smallvil example; see [LICENSE-SMITHAY](LICENSE-SMITHAY).
