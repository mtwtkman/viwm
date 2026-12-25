# viwm

A lightweight, Vim-inspired modal Wayland compositor written in Rust with Smithay.

viwm provides keyboard-driven tiling, globally numbered workspaces with Vim-style tiled tab pages, a built-in status
bar, and event-driven native rendering. Single-display native Wayland and
nested sessions are the default. Experimental native multi-monitor support
is opt-in; XWayland is outside its scope.

## Requirements

- Linux 5.3 or later.
- Native sessions: DRM/KMS, GBM, EGL/GLES, libinput, udev, libxkbcommon,
  Wayland, and a working libseat backend (seatd or logind/elogind).
- FreeType (Unicode title glyphs).
- PulseAudio client library (libpulse); a running PulseAudio or PipeWire-Pulse
  server is optional for volume controls and status.
- Build from source: Rust/Cargo, a C toolchain, pkg-config, and the development
  packages for the libraries above.

Optional programs: foot (default terminal), fuzzel (default launcher) or wofi,
Fcitx 5 and an input engine such as Mozc (IME), swaylock and swayidle
(lock/idle in native mode), and Fontconfig (font selection and Unicode title fallback). Install a color emoji font such as Noto Color Emoji for emoji titles.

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
| `Super+hjkl` | Focus without switching to Normal |
| `Super+Shift+hjkl` | Move a window without switching to Normal |
| `Shift+hjkl` | Move windows (Normal) |
| `+` / `-`, `>` / `<` | Resize height or width (Normal) |
| `Super+=` | Equalize splits |
| `s` / `v` | Select the next top/bottom or side-by-side split (Normal) |
| `Super+1..9`, `Super+0` | Select workspace 1–10 globally |
| `Super+Shift+1..9`, `Super+Shift+0` | Move the focused window to workspace 1–10 without following |
| `Super+t` | Launch an application in a new tab of the current workspace |
| `Super+g` / `Super+Shift+g` or `gt` / `gT` (Normal) | Cycle tab pages inside the current workspace |
| `Super+Shift+t` | Move the focused window into a new tab of the current workspace |
| `t`, `Tab` / `Shift+Tab`, `Shift+t` | Transitional local workspace creation/cycling/close (Normal) |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Move the focused window to the next/previous workspace (Normal) |
| `f` (Normal) / `Super+f` | Toggle fullscreen |
| `Super+Shift+Space` / `:float` | Toggle the focused window between tiled and floating |
| `Super+Space` | Switch focus between floating and tiled layers |
| `Super+m` | Minimize the focused tile, or restore the current tab's single minimized window |
| `Alt+Space` | Launch an app with the configured launcher (same as `:app`) |
| `Super+Enter` | Reopen the startup client (native) |
| `Ctrl+Alt+F1–F12` | Switch TTY (native) |
| `Super+Shift+e` | Exit viwm |

| Command | Action |
| --- | --- |
| `:app` | Launch an app with automatic placement |
| `:sp` / `Super+x` | Launch in a top/bottom split |
| `:vsp` / `Super+v` | Launch in a side-by-side split |
| `:ws` | Launch in a new workspace |
| `:ws N` | Select workspace number N (create if absent) |
| `:tab` | Launch an application in a new tab of the current workspace |
| `:tabdetach` | Move the focused window into a new tab of the current workspace |
| `:ls` | Search all existing window titles and focus the selected window |
| `:move N` | Move the focused window to workspace N (create if absent) |
| `:q` / `Super+q` | Close the focused window |
| `:tabc` | Close all windows in the current tab, then close the tab |
| `:qa` | Close all windows in the current workspace (all of its tabs), then select another window if available |
| `:exit` | Exit viwm |

`:ls` uses a transient dmenu-compatible picker to search live titles across all outputs, workspaces and tabs. Selecting a row focuses that existing window in Insert mode; Escape preserves the previous focus and layout. Known fuzzel/wofi launchers are inferred, or set `window_picker = wofi --dmenu` (a non-forking command returning the exact selected row on stdout). Picker titles are not cached by viwm. Optional action binding: `list_windows = Alt+Tab`.

New windows in the same split direction join the parallel group, normalizing existing relative sizes; perpendicular groups stay independent. Tiled content is clipped to its assigned area if an application cannot shrink any further.

Each tab can minimize one tiled window; floating windows cannot be minimized. `Super+m` restores the hidden window regardless of current focus, restoring its prior split tree if the remaining layout is unchanged or inserting it like a new app otherwise. A minimized window keeps its tab/workspace alive; the workspace badge gains a `*` prefix. `:ls` includes and restores minimized windows, and `:tabc` / `:qa` include them in their close scope.

The scoped close commands request ordinary application close, respecting save dialogs. The compositor remains running and removes empty tabs/workspaces after the clients close; at least one visible empty page remains per connected output if necessary.

## Configuration

viwm reads `$XDG_CONFIG_HOME/viwm/config` (default
`~/.config/viwm/config`) once at startup. All entries are optional.

```ini
# Default native output mode
multi_monitor = false

# Default launcher (or: wofi --show drun)
launcher = fuzzel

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

# Workspace badges (on each output)
workspace_background = #161D2C
workspace_foreground = #EFF2F6
active_workspace_background = #507A52
active_workspace_foreground = #EFF2F6
```

Use an installed font family (requires `fc-match`) or an absolute TTF/OTF
file path. Sizes are in pixels: 8–32 for the font, 12–64 for the toolbar,
with at least four pixels of vertical padding. Status icons use the same font size. The battery lightning icon indicates charging or connected external power; hover shows the reported battery state. Colors use `#RRGGBB`. The volume icon distinguishes the default Bluetooth audio sink (headphones) from other outputs (speaker), with a separate muted icon for each.
Resource indicators color only the icon using the existing sampled metrics;
the numeric value retains the mode foreground. Missing readings stay hidden. Memory uses percent used, temperature
uses degrees Celsius, and CPU uses the one-minute load average normalized by
the number of online logical CPUs at startup (100% = load equal to that
count, not CPU utilization). The displayed load remains unnormalized.
For each metric, values below the medium threshold are low, values at or
above the high threshold are high, and the rest are medium. All settings
below are optional; these are the defaults.

```ini
memory_medium_threshold = 60
memory_high_threshold = 85
memory_low_foreground = #A3D5A3
memory_medium_foreground = #EBCB8B
memory_high_foreground = #FF9AA2
cpu_medium_threshold = 75
cpu_high_threshold = 150
cpu_low_foreground = #A3D5A3
cpu_medium_foreground = #EBCB8B
cpu_high_foreground = #FF9AA2
temperature_medium_threshold = 60
temperature_high_threshold = 80
temperature_low_foreground = #A3D5A3
temperature_medium_foreground = #EBCB8B
temperature_high_foreground = #FF9AA2
# Battery capacity bands (inclusive upper bounds: 20, 50, 80, 100)
battery_20_foreground = #FF9AA2
battery_50_foreground = #EBCB8B
battery_80_foreground = #88C0D0
battery_100_foreground = #A3D5A3
```

Restart viwm to apply changes.

The launcher is an executable and optional arguments (quotes and backslash
escapes are supported; no shell expansion). For Wofi use
`launcher = wofi --show drun`. A custom launcher must run in the foreground
as a Wayland layer-shell client and spawn the selected application before
exiting (not daemonize or replace itself with the application). viwm retains
originating-output placement for launched windows. Fuzzel/Wofi automatically
receive the active monitor unless an explicit monitor option is provided.

### Native multi-monitor (experimental)

Set `multi_monitor = true` before launching `viwm --native` with displays
connected to the same GPU. Optionally specify each connector's absolute
logical x/y position, for example:

```ini
multi_monitor = true
output.HDMI-A-1 = 0 0
output.eDP-1 = 1920 0
```

Use connector names reported in the startup log (`Native output NAME:
WIDTHxHEIGHT at X,Y`). Negative positions are supported. Unrecognized or
disconnected connectors are ignored; unspecified outputs are placed
to the right of configured ones at their native resolutions. Overlapping
configured rectangles fall back to automatic positioning for the later output.
No config reload is performed.

Pointer motion over a visible window focuses it without a click. Keyboard focus and window moves center the compositor cursor on the selected window; active grabs, launchers, and session locks suspend automatic focus changes.

Each monitor shows one globally numbered workspace, with at least one tab page. Each page owns its tiling tree, remembered focus, and fullscreen state; ordinary app launches and splits affect only the selected page. `Super+t` (or `:tab`) launches in a new page, `gt` / `gT` cycle pages without changing workspace numbers, and closing the last window removes its page if another remains. `Super+Shift+t` / `:tabdetach` move the focused window to a new adjacent tab without relaunching it; moving the sole window in a page is a no-op (unless a pending client still belongs to the source). The centered title shows `[current/total]` only when the workspace contains multiple pages. Hidden empty workspaces are removed; a visible workspace remains available even without windows. Selecting a numbered workspace restores its last selected page. Fullscreen displays just the focused window on that page's output. Selecting an existing number focuses its owning monitor; a new number belongs to the current monitor. Each toolbar lists the workspaces owned by that output in ascending number order and highlights only the visible workspace on the focused output. The old monitor color keys are accepted as aliases for the workspace color keys. Directional focus and window movement can cross monitor edges;
launchers target the active monitor.

With `multi_monitor = true`, viwm exposes version 2 of
`wlr-output-management-unstable-v1` for connected heads with independently
usable CRTCs. External tools such as kanshi can set positions and enable or
disable outputs, including disabled heads that remain connected. At least one
output must remain enabled. Enable and mode changes rebuild native scanout and
report success after presentation; on failure viwm restores the former
output policy. All connector-advertised modes (including their refresh rates)
are selectable; unit scale and normal transform only. For kanshi profiles
matching make/model/serial rather than connector names, install the runtime
libdisplay-info library (the same EDID decoder used by wlroots). It is loaded
only when multi-monitor is enabled; missing EDID fields use `Unknown`.
Unsupported configurations fail. The protocol is not exposed in default
single-output sessions.

For example, start `kanshi &` from the viwm init script and use:

```ini
profile docked {
    output eDP-1 disable
    output HDMI-A-1 enable position 0,0
}
profile mobile {
    output eDP-1 enable position 0,0
}
```

viwm retains its startup positions as defaults until an external profile
is applied. If hotplug would leave no enabled connector, a surviving display
is enabled as a fail-safe until the external manager applies its profile.

The default `false` retains the single-output DRM selection path and ignores
output positions. With multi-monitor enabled, same-GPU DRM connector events
rebuild scanout only when the topology changes. A brief black transition is
expected. Disconnected outputs' workspaces migrate to a remaining monitor; when all
displays are disconnected the session retains its last logical layout until
a usable connector returns. Reconnecting creates a new output workspace;
migrated workspaces stay where they were moved. An active session lock is preserved
across topology changes. Mirroring, fractional scale and multiple GPUs are
outside the scope.

### Direct window keybindings

Optional startup-only action bindings override the corresponding direct defaults:

```ini
focus_left = Super+h
move_window_left = Super+Ctrl+h
toggle_fullscreen = Super+f
new_tab = Super+t
move_window_to_new_tab = Super+Shift+t
tab_next = Super+g
tab_previous = Super+Shift+g
toggle_floating = Super+Shift+space
toggle_minimize = Super+m
focus_layer = Super+space
close_window = Super+q
launch_split_horizontal = Super+x
launch_split_vertical = Super+v
```

Modifiers are `Super`, `Ctrl`, `Alt`, and `Shift`; combine them with `+`
and an XKB key name. Modifiers match exactly. Unspecified actions retain their
default direct shortcuts; a customized action's previous direct chord is not
reserved. Duplicate actions, conflicting chords, and reserved session/mode
shortcuts are rejected. Choose chords that do not conflict with client typing.
Use `workspace_1 = Super+1` or `move_to_workspace_1 = Super+Shift+1` to customize numbered workspace actions.
Supported action names: `focus_{left,down,up,right}`,
`move_window_{left,down,up,right}`, `resize_{height,width}_{grow,shrink}`,
`equalize`, `toggle_fullscreen`, `toggle_floating`, `toggle_minimize`, `focus_layer`, `new_tab`,
`move_window_to_new_tab`, `tab_next`, `tab_previous`, `list_windows`, `close_window`, `close_tab`, `close_workspace`, `split_horizontal`,
`split_vertical`, `launch_split_horizontal`, and `launch_split_vertical`. The same named actions can be entered as Ex commands.
The `launch_split_*` actions open the configured launcher immediately; `split_*` only select the direction for the next launch.
The former Super+w prefix remains temporarily compatible during migration.
Directional moves swap aligned tiles but reparent a window across an asymmetric
split, preserving the surviving dividers. At an output edge, the window enters
the adjacent output on the near side, splitting along the movement axis.
If neither a local neighbor nor another output exists in that direction, move
the focused tile to a full outer row/column on that edge, preserving the
remaining split tree. A tile already spanning the requested edge is unchanged.
A pending split for the next application launch is unchanged.

### Floating windows

A floating window belongs to its current tab page, above the tiled layer.
Toggle with `Super+Shift+Space` or `:float`. Use the usual directional
window-move keys (Super+Shift+hjkl) to move it in 32px steps, and the Normal
resize keys `+`, `-`, `>`, `<` to adjust its height or width in 32px steps.
Geometry is clamped to the output's usable area; moving across an edge
retains floating state. Workspace movement, fullscreen and tab switching
preserve the floating geometry. `Super+Space` switches focus between the
layers. Explicitly tiling again inserts the window into the current split tree.

Optional startup-only rules use the exact Wayland app ID, one rule per line.
A title regular expression and initial size/position are optional:

```ini
float = firefox title='^Picture-in-Picture$' size=10ppt,10ppt position=90ppt,90ppt
float = firefox title='Extension:.*Bitwarden.*'
float = org.gnome.Calculator
float = pavucontrol
```

The first matching rule applies once per window, including a late app ID or
title change. Put specific title rules before app-only defaults. Single quotes
preserve regex backslashes; use `^` and `$` to require an exact title match.
Size is width,height; position is x,y from the usable output's top-left
(excluding the toolbar). `ppt` or `%` means an integer percentage of the
corresponding output dimension, `px` or bare integers mean logical pixels.
Omitted size uses two-thirds of the usable output; omitted position centers
the window. Geometry is clamped to fit. Explicit `:sp` / `:vsp` launches
remain tiled and manual toggles/moves/resizes are not overridden. Regexes are
compiled once at startup and evaluated only on matching app metadata events;
there is no extra background monitor or general window rule engine.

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
