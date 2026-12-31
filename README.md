# viwm

A lightweight, Vim-inspired modal Wayland compositor written in Rust with Smithay.
viwm focuses on keyboard-driven tiling, globally numbered workspaces with
Vim-style tabs, a built-in status bar and event-driven rendering.

## Requirements

- Linux 5.3 or later; x86-64 for the published executable.
- DRM/KMS, GBM, EGL/GLES, libinput, udev, libxkbcommon and Wayland.
- libseat with a working logind/elogind or seatd backend for native sessions.
  The seatd daemon is not required when logind/elogind is used.
- FreeType and libpulse. A PulseAudio or PipeWire-Pulse server is optional.
- Build from source: Rust/Cargo, a C toolchain, pkg-config and the corresponding
  development libraries.

Optional programs: foot (terminal), fuzzel or wofi (application launcher),
Fcitx 5 with an input engine such as Mozc, swaylock/swayidle, mako for notifications,
and Fontconfig.
Install a color emoji font such as Noto Color Emoji for emoji titles.
Same-GPU multi-monitor sessions can optionally use kanshi and libdisplay-info.
Native sessions advertise linux-dmabuf when the selected GPU has a usable render
node and import formats; otherwise applications can use wl_shm. Set
`VIWM_DISABLE_DMABUF=1` before launch to use the shared-memory path for comparison
or to work around a graphics-driver issue.

## Installation

Download the single x86-64 glibc executable from
[GitHub Releases](https://github.com/mtwtkman/viwm/releases):

```sh
install -Dm755 viwm-x86_64-linux-glibc ~/.local/bin/viwm
```

Or build from source:

```sh
cargo build --locked --release
install -Dm755 target/release/viwm ~/.local/bin/viwm
```

Ensure `~/.local/bin` is on your PATH.

## Running viwm

From a local TTY as a regular user with a valid `XDG_RUNTIME_DIR`:

```sh
dbus-run-session -- viwm --native
```

The session starts without an application by default. Specify `-c PROGRAM` to
launch one startup client, or launch applications explicitly from your init script.
The `terminal` config command is independent of `-c`. Configure a launcher only
if you need it, for example: `viwm --native --launcher 'wofi --show drun'`.
For Fcitx 5, an explicit foot startup client and an optional Caps Lock-to-Ctrl mapping:

```sh
XKB_DEFAULT_OPTIONS=ctrl:nocaps dbus-run-session -- viwm --native --ime fcitx5 -c foot
```

Omit `dbus-run-session --` if a session bus already exists.
Omit `--native` to run nested inside an existing graphical session.
Native sessions enable tap-to-click on devices that support it; set
`tap_to_click = false` in the configuration to opt out. Nested sessions use
the host compositor's input settings.

| Option | Purpose |
| --- | --- |
| `--native` | Run directly on a Linux TTY (must be first) |
| `-c PROGRAM` / `--command PROGRAM` | Optional startup client (none by default) |
| `--launcher COMMAND` | Optional launcher command including arguments (none by default) |
| `--config PATH` | Override the configuration file |
| `--startup PATH` | Override the session init executable |
| `--no-startup` | Skip session init |
| `--ime PROGRAM` | Start a dedicated input method |
| `--xkb-file PATH` | Load a complete XKB keymap |
| `--retain-clipboard` | Retain up to 128 KiB of clipboard text in RAM; cleared on lock |
| `--version` | Print the version (standalone) |

## Configuration

[**example/default.config**](example/default.config) is the complete,
commented reference for configuration keys, actual defaults, optional output
positions, floating rules, and direct action bindings. Copy it from a checkout:

```sh
config_dir="${XDG_CONFIG_HOME:-$HOME/.config}/viwm"
mkdir -p "$config_dir"
cp -n example/default.config "$config_dir/config"
```

All settings are optional. They are read at startup and only when explicitly
requested by `:reload` or `Super+Shift+c` (rebind via `reload_config`).
Invalid configuration leaves the previous settings active; no filesystem
watcher or polling is used. Multi-monitor mode, output positions, tap-to-click, CLI
options and the init script remain startup-only. Reloaded floating rules apply
on subsequent application metadata events, not by rearranging existing windows.
For example, `terminal = foot` enables the terminal shortcut and
`launch_terminal = Super+Enter` is its default binding. Move the former
`launcher = ...` config value to `--launcher '...'`; the old key is ignored
with a startup warning. Without `--launcher`, launcher-based commands and
shortcuts are disabled.
The default path is `~/.config/viwm/config` (or
`$XDG_CONFIG_HOME/viwm/config`). Default direct bindings are shown commented
because they are already active; uncomment an action only to override it.

### Session init

Create an executable `~/.config/viwm/init` (under the same XDG config directory):

```sh
#!/bin/sh
dbus-update-activation-environment WAYLAND_DISPLAY XDG_CURRENT_DESKTOP XDG_SESSION_TYPE

# Optional startup applications: uncomment to launch one.
# foot &

# Optional services. On systemd systems with PipeWire user units, do not
# start a second PipeWire instance here.
# pipewire &
# swayidle -w before-sleep 'swaylock -f' &
# kanshi &
# mako &
```

```sh
chmod +x "${XDG_CONFIG_HOME:-$HOME/.config}/viwm/init"
```

The init script runs asynchronously once per session. Set environment
variables (including `GTK_THEME`, `XDG_CURRENT_DESKTOP=viwm`,
`XDG_SESSION_TYPE=wayland` and XKB options) before starting viwm, not in init.
Use `--ime` to start Fcitx 5 instead of duplicating it in init.
Applications inherit `VIWM_SESSION_DISPLAY` naming the ordinary session socket.
Use this for long-lived external integrations that need a stable mount source;
launcher children may have a short-lived routed `WAYLAND_DISPLAY` for placement.
Do not override a launched application's `WAYLAND_DISPLAY` for normal use.

Non-focusing top/overlay layer-shell clients such as mako can display notifications
without taking keyboard focus or reserving desktop space; notifications are hidden
when the session is locked. Use `notify-send 'Test notification'` to check.

## Controls

Insert mode forwards input to applications; Normal mode controls windows.
Enter commands with `:` in Normal or `Super+:` in Insert, execute with Enter,
and cancel with Esc (or Backspace on an empty command). The bar background
indicates the current mode.

| Key | Action |
| --- | --- |
| `Super+Esc` / `Super+[` | Enter Normal |
| `i` | Return to Insert |
| `hjkl` | Focus a neighboring window (Normal) |
| `Super+hjkl` | Focus without switching to Normal |
| `Super+Shift+hjkl` | Move a window without switching to Normal |
| `Shift+hjkl` | Move windows (Normal) |
| `+` / `-`, `>` / `<` | Resize height or width (Normal) |
| `Super+=` | Equalize splits |
| `Super+q` | Close the focused window |
| `Ctrl+Shift+q` | Close the current workspace's windows and tabs (same as `:qa`) |
| `Super+x` / `Super+v` | Open the launcher for a top/bottom or side-by-side split |
| `s` / `v` | Select the next top/bottom or side-by-side split (Normal) |
| `Super+1..9`, `Super+0` | Select workspace 1–10 globally |
| `Super+Shift+1..9`, `Super+Shift+0` | Move the focused window to workspace 1–10 and follow focus |
| `Super+t` | Launch an application in a new tab of the current workspace |
| `Super+g` / `Super+Shift+g` or `gt` / `gT` (Normal) | Cycle tab pages inside the current workspace |
| `Super+Shift+t` | Move the focused window into a new tab of the current workspace |
| `t`, `Tab` / `Shift+Tab`, `Shift+t` | Transitional local workspace creation/cycling/close (Normal) |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Move the focused window to the next/previous workspace (Normal) |
| `f` (Normal) / `Super+f` | Toggle tab-local full-size view |
| `Super+Shift+Space` / `:float` | Toggle the focused window between tiled and floating |
| `Super+Space` | Switch focus between floating and tiled layers |
| `Super+m` | Minimize the focused tile, or restore the current tab's single minimized window |
| `Alt+Space` | Launch an app with the configured launcher (same as `:new`) |
| `Super+Enter` | Launch the configured `terminal` command (no-op if unset; rebind via `launch_terminal`) |
| `Ctrl+Alt+F1–F12` | Switch TTY (native) |
| `Super+Shift+c` | Reload configuration explicitly |
| `Super+Shift+e` | Exit viwm |

| Command | Action |
| --- | --- |
| `:reload` | Reload configuration explicitly |
| `:new` | Launch an app with automatic placement |
| `:sp` / `:vsp` | Launch in a top/bottom or side-by-side split |
| `:sp t N` / `:vsp t N` | Move the focused window to tab N of the current workspace, split there and follow focus |
| `:move_to_next_tab` / `:move_to_prev_tab` | Move the focused window to the next/previous tab, wrap and follow focus |
| `:ws` | Launch in a new workspace |
| `:ws N` | Select workspace number N (create if absent) |
| `:tab` | Launch an application in a new tab of the current workspace |
| `:tabdetach` | Move the focused window into a new tab of the current workspace |
| `:ls` | Search all existing window titles and focus the selected window |
| `:pick` or `Super+p` | Focus a visible window by its letter label across outputs (Esc cancels) |
| `:move N` | Move the focused window to workspace N and follow focus (create if absent) |
| `:float` | Toggle floating / tiled |
| `:q` | Close the focused window |
| `:tabc` | Close all windows in the current tab, then close the tab |
| `:qa` | Close all windows in the current workspace (all of its tabs), then select another window if available |
| `:exit` | Exit viwm |


Direct actions can be rebound at startup with exact `Super`, `Ctrl`, `Alt`
and `Shift` modifiers and an XKB key name. Every named action in the
[configuration template](example/default.config) also works as an Ex command.
The former Super+w prefix remains compatible.

## Window management

- Each numbered workspace contains at least one Vim-style tab with its own
  tiled split tree, remembered focus and expanded-window state. Opening or
  splitting an app affects the selected tab; `:tab` creates a new tab,
  `:ws` creates a workspace. The toolbar shows `[current/total]` when multiple
  tabs exist and highlights only the focused output's active workspace.
  New windows in the same split direction normalize existing sibling weights;
  perpendicular groups remain independent. Content exceeding an assigned tile
  is clipped, including when an application cannot shrink below its minimum.
- Pointer motion focuses visible windows; keyboard focus/moves center the
  pointer. Active grabs, launchers and locks suspend automatic focus changes.
- Directional window moves swap aligned tiles and promote asymmetric tiles
  beside the adjacent tile on its approach side, like Sway. A nested tile at a
  partial edge first moves into a local outer row/column; a tile spanning that
  edge enters the neighboring output on its near side. `Super+f` / Normal `f`
  enlarges the focused window to the tab's work area, hides its siblings,
  and restores their split layout on the next toggle. The toolbar stays visible.
  The existing `toggle_fullscreen` action name remains compatible. Client-requested
  fullscreen (for example F11) still uses the whole output and hides the toolbar.
- Floating windows belong to the current tab; move and resize them in 32px
  steps. Toggle back to tiled with `Super+Shift+Space`/`:float`.
  Optional app-ID/title rules are documented in the configuration template.
- One tiled window per tab can be minimized. `Super+m` restores it, `:ls`
  includes it, and its workspace badge gains a `*` prefix. Floating windows
  cannot be minimized.
- `Super+p` (configurable as `pick_window`) labels exposed windows on each
  visible page. Type the label to focus in Insert mode. Above 26 windows,
  type multiple letters. Esc keeps the original mode and focus.
- `:ls` opens a dmenu-compatible picker for existing windows across all
  workspaces/outputs. Fuzzel or Wofi is inferred from the explicitly supplied launcher.
  With another launcher, configure `window_picker` explicitly; there is no fallback.
- In Command mode, press Tab for contextual dmenu completion (command names,
  `sp t` / `vsp t` arguments, existing tab and workspace numbers). Selecting a
  row fills the command; Return executes it. Escape cancels only the picker.
- `move_to_next_tab` and `move_to_prev_tab` can be bound in config, with no
  default bindings; the destination uses normal automatic tiling.
  `:q`, `:tabc` and `:qa` request normal client closure, respecting dialogs.
  Hidden empty workspaces and empty redundant tabs are reclaimed; each enabled
  output retains a visible workspace.

## Native multi-monitor

Single-output mode is the default. Enable same-GPU multi-monitor with
`multi_monitor = true`. Optional `output.CONNECTOR = x y` startup positions
use logical coordinates and connector names from the startup log.

Kanshi can manage positions, advertised modes and enable/disable state via
the opt-in wlr-output-management v2 protocol. Install libdisplay-info if
profiles match EDID make/model/serial. At least one output must remain enabled.

Example kanshi configuration:

```ini
profile docked {
    output eDP-1 disable
    output HDMI-A-1 enable position 0,0
}
profile mobile {
    output eDP-1 enable position 0,0
}
```

Hotplug is event-driven. Workspaces on a disconnected output migrate to a
surviving output; reconnecting creates a new output workspace. Lock state is
preserved. Multi-monitor support is experimental; mirroring, fractional scaling,
multiple GPUs and XWayland are outside the current scope.

---

Based in part on Smithay's Smallvil example; see [LICENSE-SMITHAY](LICENSE-SMITHAY).
