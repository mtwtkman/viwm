# viwm

A minimal, modal Wayland compositor inspired by Vim, written in Rust using Smithay.

Customize toolbar appearance with the startup-only configuration below. Other customization is by editing source and rebuilding; no plugin system or runtime configuration framework.

Status: native single-output MVP validated on ThinkPad X121e / Void Linux. Additional compatibility work remains.

## Nested smoke test

Install Rust, Wayland, EGL/GLES, xkbcommon and PulseAudio client development libraries, and foot. From an existing Wayland session run:

```sh
cargo run --release -- -c foot
```

Check terminal rendering, typing, pointer clicks and scrolling. Close the host window to exit. This baseline is adapted from Smithay v0.7.0 Smallvil (MIT; see LICENSE-SMITHAY). It still uses continuous redraw in nested mode. A new toplevel splits the focused tile only when its first image arrives; closing or hiding a tile lets its sibling fill the space. The default Insert mode forwards keys to the client. Press **Super+[** or **Super+Escape** to
enter Normal mode, use **h/j/k/l** to focus the window to the left/down/up/right,
and press **i** to return to Insert mode. To focus a neighboring tile without
changing modes, press **Super+w**, then **h/j/k/l** within 1.5 seconds. Focus wraps
to the opposite edge of the current tab, preferring the same row or column;
swaps and resizing do not wrap. Reversing direction across a shared boundary
prefers the window that had focus before the move, if it is equally near. **Escape**
cancels the chord; an unrelated key is handled in the current mode as usual.
Press **Super+:** from Insert (on US keyboards, Super+Shift+;) to open the
command line directly; Escape cancels it and Enter executes it, returning to
Insert without a separate mode switch. Plain **:** in Normal still returns
to Normal after a canceled command.
In Normal mode, type **:q** and press
**Enter** to ask the focused app to close its window. The toolbar shows the
command as you type; **Escape** cancels it and **Backspace** edits it or exits
command entry when the input is already empty. Plain
**q** does not close the window, and the command does not kill the app or exit viwm.
An unknown command, an empty focus target for **:q**, or failure to start
fuzzel from **:app** is shown in the toolbar until the next key or click.
Tiles have a one-pixel gap only where they meet; there is no outer margin.
In Normal mode, **f** toggles fullscreen for the focused window. The original
split layout remains intact, and each tab remembers its fullscreen window.
Exit fullscreen before moving or resizing a tile. Opening a new window on
the active tab restores tiling. The focused app may also request fullscreen.
The toolbar hides in fullscreen, except while entering a command.
**Shift+h/j/k/l** swaps the focused window with the neighbor in that direction,
keeping focus on the moved window.
**t** opens a new tab page, **gt / gT** cycle forward/back (also **Tab / Shift+Tab**), and
**Shift+t** closes the current page only if it is empty. Each page keeps its
own layout, next split direction and remembered focus. Permanently closing
the last window on any page except the first removes that page; if it was
active, focus returns to the page on its left. Temporary unmaps do not close pages. **Ctrl+Tab** and
**Ctrl+Shift+Tab** move the focused window to the next or previous page and
follow it, without restarting the app. New windows open on the active page;
switching does not close hidden clients.
Windows that negotiate XDG decorations, including foot, have no per-window frame
or title bar. The viwm toolbar remains visible. Apps that draw their own header
without negotiating decorations may still display it.
In Normal mode, **v** selects a
side-by-side split and **s** a top/bottom split for the next window opened.
The override is consumed by the next actual split; press **Escape** in Normal
mode to cancel it. Without an override, the longer axis is used. Normal-mode
keys are not typed into the client. This nested test does not exercise native DRM.
In Normal, use **+/-** to grow/shrink the focused tile's height, or
**> / <** for width. Repeat the key without reentering a prefix. Each press
moves the nearest divider on that axis by five percentage points of its parent
region, with the existing manual resize limits and unchanged focus.
**Super+w**, then **=**, equalizes the
active tab's parallel rows/columns while preserving split topology and focus.
Equalization is explicit; adding/removing a tile still splits/reflows locally.

For an automated nested input check without a physical desktop, install
`Xvfb`, `xauth`, `xdotool`, `wev`, `foot`, `swayidle` plus the X11 xkbcommon runtime and Mesa software GL, then run:

```sh
cargo build
bash tests/nested-input.sh ./target/debug/viwm
```

The script starts a private Xvfb display and checks that a Wayland client
receives real nested motion, click, scroll and keyboard events. It also checks
that opening a second client divides the first tile, modal keys move focus
or swap and resize tiles without leaking to either client, closing the client fills the output again,
an explicit split direction only applies once, and tab pages keep separate
layouts and focus even when a hidden client exits. The top bar (24 pixels by default)
shows the active tab out of the total and the focused window's title; its
background color indicates Insert or Normal in both windowed and native sessions. Titles are
clipped to the available width; the current bitmap font displays unsupported
characters as question marks. Its texture updates with mode, tab, title,
output width or a changed status value. The nested test also uses Python 3 and
libX11 to check the bar in the rendered window, not just the tiling geometry.
It verifies that foot maps after negotiating server-side decoration even when
requesting client-side decoration.
It does not exercise native libinput/DRM or display-state restoration.

## Application pop-up menus

Wayland application menus can use pointer and keyboard input while they are
open. Click an item, press Escape, or click outside to dismiss the menu.
Closing a focused dialog returns keyboard focus to its parent when that
parent is still on the active tab. Otherwise, focus goes to the neighboring
split that fills the vacated tile. Dialogs remain tiled.
The nested suite exercises a real GTK 4 menu in a private Xvfb display; run
`bash tests/nested-popup.sh ./target/debug/viwm` with GTK 4 introspection and
PyGObject installed.

Wayland clients can middle-click to paste selected text via the PRIMARY
selection, independently of clipboard copy/paste. The nested check
`bash tests/nested-primary.sh ./target/debug/viwm` uses two GTK processes.

## Pointer cursors

The nested and persistent native sessions display cursor images supplied by
Wayland apps and honor requests to hide the pointer. A small built-in arrow
covers areas such as the toolbar, where no app supplies a cursor. Native
smoke mode still uses the yellow diagnostic marker. No desktop cursor renders
above the lock screen.

## Application launcher

With fuzzel installed on `PATH`, enter Normal mode with **Super+[** or **Super+Escape**,
type **:app**, and press **Enter**. fuzzel searches installed desktop entries
using its own configuration. **:sp** opens the chosen app in a top/bottom
split, **:vsp** in a side-by-side split, and **:tab** in a new tab. These place
the first new Wayland window from the launch. **:app** keeps normal automatic
placement. When a new window from one of these commands is shown and receives
keyboard focus, viwm switches to Insert mode. Canceling or selecting an app
that opens no new window leaves the mode unchanged. Launches that reuse an
existing Wayland connection do not move or activate an existing window.
You can also run `fuzzel` from foot without this automatic mode switch.
The launcher appears above the tiled windows. If no new window takes focus,
keyboard input returns to the previous tile or the split that replaced it.
Use the default
exclusive keyboard focus and either `top` or `overlay`. This is one transient
launcher on one output, not support for panels, reserved space or desktop
backgrounds. A desktop lock closes the launcher.

A focused application can also request activation of an existing window via
`xdg-activation-v1` using a recent keyboard or pointer event. viwm consumes
the token once, invalidates it on a new press or lock/VT handoff, and respects
active grabs. This can focus a window in another tab without moving it.

## Idle inhibition

viwm honors Wayland idle inhibitors on mapped, visible application toplevels.
A video player can keep the desktop from entering idle while its visible
window requests inhibition. Hiding that window on another tab, covering it
with fullscreen, unmapping it, or switching away from the native VT releases
the inhibition; it can become active again when visible. The app must request
inhibition itself. Manual lock and suspend commands remain independent.

## Toolbar appearance

viwm reads `$XDG_CONFIG_HOME/viwm/config` (default `~/.config/viwm/config`) once
before starting a session. A missing default file uses the built-in defaults.
Use `--config PATH` after `--native` (or in nested mode) to choose a different
file; an explicitly specified missing file is an error.

Example (these are the defaults):

```ini
font = builtin
font_size = 8
toolbar_height = 24
insert_background = #202B43
normal_background = #314533
command_background = #4A3753
insert_foreground = #EFF2F6
normal_foreground = #EFF2F6
command_foreground = #EFF2F6
```

All values are optional. Sizes are pixels: font size 8–32, bar height 12–64,
and font size must be at least 4px smaller than the height. The default
`builtin` bitmap glyphs are scaled without loading external fonts.
Set `font = Hack Nerd Font Mono` to select an installed family using
Fontconfig's matching (including fallback), or
`font = /absolute/path/to/font.ttf` (also supports `~/...`) for an exact
TrueType/OpenType file without Fontconfig. A monospace font is recommended.
Only a bounded printable-ASCII coverage atlas is retained after startup;
glyph advance determines layout width, and the built-in status icons are
unchanged. A missing/invalid explicit font file fails at startup.

Backgrounds and foregrounds are opaque `#RRGGBB`. Each mode foreground
colors the toolbar text, date/time, numeric values and icons. Error notices
and the dark hover popup retain their separate high-contrast palette. Command entry (including the empty prompt)
uses its own background whether entered from Insert or Normal; Escape,
empty Backspace and completed commands restore the originating mode unless
the command itself changes modes. Choose contrasting foreground/background pairs for each mode. Blank lines, full-line `#` comments and inline comments are accepted:
`font_size = 12 # px`, `insert_background = #202B43 # navy`. A hash
inside a font name or path is literal unless it starts the value or is
preceded by whitespace.
Unknown keys, duplicates, invalid or oversized files fail at startup.
No hot reload, file watcher or periodic font work is introduced. Outline
glyphs are rasterized using a statically linked Rust dependency; named font
selection invokes `fc-match` once at startup.
Restart viwm to apply changes. The configured height is also used by
window placement, pointer hit testing and hover popups.

Status icon/label groups occupy only the width required by their current
values, with a 3px gap (also between each icon and its value). Unavailable
widgets reserve no space.

## Toolbar hover details

Hover a visible status icon for a small noninteractive overlay below the
toolbar. RAM shows used/total MiB; load shows the one-, five- and fifteen-minute
averages; temperature, volume, radio, network and battery show their current
status. The overlay disappears when the pointer leaves the icon; it does not
replace the window title or reserve window space. Commands and errors take
precedence. Hover uses already collected data, with no additional timer,
process or polling. The background shows the current input mode, and the
tab indicator is just the active number and count.

## Resource status

The native toolbar shows used RAM (MemTotal minus MemAvailable, as a
percentage), the one-minute load average (not CPU utilization percentage),
and CPU temperature in Celsius when a supported CPU sensor is found. CPU
temperature uses the hottest [coretemp](https://docs.kernel.org/hwmon/coretemp.html) reading or AMD
[k10temp](https://docs.kernel.org/hwmon/k10temp.html) Tdie (Tctl control
temperature if Tdie is unavailable), with a CPU-labelled thermal zone fallback. Unavailable
fields occupy no space. All metrics are sampled together every 10 seconds
while the toolbar is visible, off the compositor thread, with no external
commands or persistent worker. Fullscreen without a toolbar, lock and
inactive VT stop scheduled sampling; returning to the toolbar requests a
fresh reading. Only changed displayed values damage the toolbar.

## Bluetooth radio status

The native toolbar shows a Bluetooth or Bluetooth-off icon when Linux rfkill
reports an available Bluetooth radio ([kernel rfkill interface](https://www.kernel.org/doc/html/latest/driver-api/rfkill.html)). An unblocked radio does not imply a
powered BlueZ controller or a connected device; the icon represents rfkill
only. If all radios are soft- or hard-blocked, the off icon appears. If no
Bluetooth radio is available, the widget takes no space. Changes follow
rfkill uevents, without periodic polling, external programs or new runtime
dependencies. To check the state on a test machine, use `rfkill list bluetooth`.

## Optional clipboard retention

Start viwm with **--retain-clipboard** to keep the latest UTF-8 clipboard text
(up to 128 KiB) in RAM after its Wayland client disconnects. This is off by
default; it does not retain a history, write to disk, preserve images, or
capture the middle-click primary selection. Locking drops the retained copy.
viwm skips clipboard sources that advertise a known password-manager or
ignore-clipboard hint; unmarked secret text is treated like any other text.
The original application still serves its clipboard normally while connected.

## Native seat probe

From a local TTY with a working libseat provider, run:

```sh
cargo run --release -- --native-probe
```

This opens a seat, selects a connected output and initializes DRM, GBM, EGL
and GLES. It submits a blue test frame and waits up to three seconds for a
page-flip event before releasing resources and exiting. Run only from a local
TTY, not inside an active graphical session. This is not a compositor session;
VT switching and session pause/resume are not supported yet.

## First interactive native smoke test (X121e / Void Linux)

This is a single-output test, not a login session or a replacement for river.
Keep the existing session configuration. A prebuilt binary for x86-64 Void
Linux glibc is available from [X121e smoke binary](https://github.com/mtwtkman/viwm/actions/workflows/x121e.yml).
Use the **Run workflow** button to build the selected branch when needed.
Download the artifact ZIP, extract the tarball inside it, then run
`sha256sum -c SHA256SUMS` and `ldd ./viwm` in the extracted directory.
The same archive includes both test helpers under `contrib/`, so no source
checkout is needed on the X121e. The idle sampler needs Python 3.
`./viwm --version` reports the package version and the source revision of the
binary without starting a session. `BUILD.txt` also lists the required glibc
symbol version.
The CI check loads the binary in a Void container; it cannot verify your GPU,
seat or input devices. Rust and build packages are not needed on the X121e.

Run the binary as your regular user from a local TTY with no other
compositor running and external displays disconnected. Use the existing libseat provider (elogind or seatd) and an
absolute, user-owned `XDG_RUNTIME_DIR`. See the
[Void session and seat guide](https://docs.voidlinux.org/config/session-management.html).

```sh
RUST_LOG=info ./viwm --native-smoke -c foot 2> ~/viwm-native-smoke.log
```

To build locally instead, install Rust/Cargo, a C linker, `pkg-config`,
`wayland-devel`, `libxkbcommon-devel`, `MesaLib-devel`,
`eudev-libudev-devel`, `libinput-devel`, `libseat-devel` and `pulseaudio-devel`, then
substitute `./target/debug/viwm` after `cargo build`.

1. The interactive test opens `foot` on the laptop panel. Confirm text is
   readable and upright. Type and run `printf 'viwm-ok\n'`. Move the pointer
   using the touchpad or TrackPoint; check that the yellow marker moves and
   that terminal selection works. The toolbar should show the mode, tab and title.
2. Press **F12** or type `exit` in `foot` and confirm the same TTY shell reappears.
   **Ctrl+Alt+Esc** is also accepted when the keymap supplies those modifiers.
   The test stops after 60 seconds of wall time as a fallback, including time
   away from the source TTY.
3. From a fresh smoke run, press **Ctrl+Alt+F1–F12** for a different TTY
   with a getty. Before switching, start `sh` in `foot` and run `echo $$`.
   Switch back before 60 seconds expire, run `echo $$` again, and check that the
   PID and on-screen text are unchanged, keyboard modifiers are not stuck, and
   the pointer and toolbar still work. If the shortcut does not switch, the
   log distinguishes `shortcut recognized` from an F-key with a missing
   modifier, and shows the starting TTY. A complete switch should show
   `paused`, `resumed`, and
   `first page flip after resume`.
   This test uses the same output and clients; it reopens DRM on reactivation.
   A declined switch or missing deactivation leaves the current session running.

On X121e, the maintainer observed the blue probe, `foot` rendering, typing
and a return to the TTY after `exit`. The original Ctrl+Alt+Esc did not work,
and Smithay logged an atomic restore error (`EINVAL`) during teardown
despite the TTY coming back. F12 was subsequently verified on the X121e.
Native pointer input and the restore warning still need a hardware check.
To isolate the restore warning, repeat with `SMITHAY_USE_LEGACY=1` for that
invocation only and compare the log; do not change the system configuration.

The X121e maintainer also confirmed that switching TTYs works with the
physical function-row fallback. The atomic restore warning has not been
confirmed resolved.

The right side of the toolbar always shows local date and time as
YYYY-mm-dd HH:MM when the configured font and available output width permit it. Native mode updates
only its clock strip on minute boundaries, without a polling process or
a clock wake while the lock screen is showing.
Native sessions show a Nerd Font battery icon and the numeric percentage on
displays with sufficient room when Linux exposes battery capacity. The icon
switches to a lightning bolt while Linux reports charging. The two symbols
are built in: no font installation is needed. Battery changes follow Linux
power-supply events. After an event, viwm reads battery status off the
compositor loop and checks once more after two seconds to allow the driver to
settle. There is no idle polling timer. For multiple system batteries, the
first by device path is shown.
On the ThinkPad X121e running Void Linux, the maintainer confirmed that
plugging in AC after starting `viwm --native` on battery switches the icon to
charging without restarting the compositor.

## Network status

Native sessions display embedded Nerd Font icons for an active wired or
Wi-Fi link, or a disconnected physical adapter. Wired is preferred if both
are up. Virtual interfaces are ignored and no icon space is reserved when
there is no known physical adapter or status is unavailable. This is local
link state, not a default-route, IP-address or Internet-reachability indicator.
Linux routing-netlink link events trigger coalesced sysfs reads off the
compositor loop, with no idle timer or network probes.

## Volume status

Native sessions show the default output volume as an embedded Nerd Font icon
and percentage, with a crossed-out speaker for mute or zero volume. The
percentage is the rounded average across the output's channels; values above
100% are not clamped to 100%. No space is reserved when audio status is
unavailable. The client subscribes to output/server events via libpulse
(PulseAudio or PipeWire's PulseAudio-compatible server), with no polling
subprocess or audio streams. All audio I/O runs off the compositor loop; the
standard local socket under `$XDG_RUNTIME_DIR/pulse/native` is monitored for
late startup and restarts without starting a sound server. Custom PulseAudio
server addresses are not monitored. The binary links the client library
(`libpulseaudio` on Void); it does not require a running audio daemon.
In an unlocked native session, the hardware volume-up/down and mute keys
work in either mode. Volume steps are five percentage points of the loudest
channel, preserving channel balance, with raises capped at 100%. Mute is
toggled separately; volume changes do not implicitly unmute. These requests
use the same audio worker, without spawning commands or forwarding the key
to the focused application.

## Keyboard keymap

Use `--xkb-file PATH` in native, nested or native smoke mode to load an
XKB text-format keymap, including existing keymaps used by other compositors:

```sh
./viwm --native --xkb-file "$HOME/.config/jp_remap.xkb" -c foot
```

The keymap applies both to application keyboard events and viwm's modal
shortcuts. A missing or invalid file fails startup instead of silently falling
back to the default. Without this option, viwm uses the normal libxkbcommon
defaults. ## Japanese input with Fcitx 5

Install Fcitx 5 and a Japanese input engine such as Mozc separately, then
start a normal session with an explicit input method:

```sh
dbus-run-session ./viwm --native --ime fcitx5 -c foot
```

If a session D-Bus is already set up, use `./viwm --native --ime fcitx5 -c foot`
directly. Do not launch another Fcitx 5 instance in the startup script; the
option supervises the selected foreground process on a private Wayland
connection. viwm does not replace an already-running Fcitx 5 on another
session bus. Use the existing Fcitx 5/Mozc configuration and hotkey. The
explicit option exposes text-input-v3 to normal applications and
input-method-v2/virtual-keyboard-v1 only to this designated client.
No IME is started or advertised without the option. Session lock input
bypasses the IME grab and synthetic IME keyboard events are blocked while
locked or the native output is inactive.

## Session startup script

Like river's init convention, normal desktop sessions (nested and `--native`)
automatically run `$XDG_CONFIG_HOME/viwm/init` (default
`~/.config/viwm/init`) if the file exists. Make it executable with
`chmod +x ~/.config/viwm/init` and give it a shebang, for example:

```sh
#!/bin/sh
# Start optional per-session applications here.
# swayidle ... &
```

Pass `--startup /path/to/executable-script` to override this file, or
`--no-startup` to skip the hook entirely. A missing default init is normal;
a non-executable or failing script is reported, not interpreted as shell
source. viwm runs the selected script once per session after the output and
Wayland listener are set up. It runs
asynchronously, uses viwm's `WAYLAND_DISPLAY`, and receives
`XDG_SESSION_TYPE=wayland` and `XDG_CURRENT_DESKTOP=viwm`. It inherits the
other session environment except `DISPLAY` and `WAYLAND_SOCKET`, with no
terminal input. Give it a shebang if it is a shell script. viwm does not
interpret the path as a shell command.

The startup log reports a missing default path, the actual launched path and
Wayland display, and the script exit status (including success). An error
does not stop viwm. The directly launched script is reaped without
polling (Linux 5.3 or newer) and stopped on normal session shutdown if still
running; background descendants are not managed. Native smoke and probe modes
do not run a startup script. viwm does not automatically read river's init
or understand riverctl commands.

## Idle notifications

viwm exposes `ext-idle-notify-v1` for clients such as swayidle. Keyboard and
pointer input reset its timers, including compositor shortcuts. The nested
test uses swayidle with inert commands to check that both idle and resume
notifications arrive. Idle notifications do not lock the screen.
Do not configure automatic suspend on the assumption that viwm locks first.

## Native session lock

The persistent `--native` session supports swaylock through ext-session-lock-v1
without any extra flag. The former `--experimental-lock` option remains accepted
for compatibility. The smoke and ordinary nested modes do not expose the lock
global. viwm does not start a locker automatically.

Run the compositor as the login shell's final command using `exec`, so compositor
failure ends the login instead of revealing an interactive shell. For an initial
disposable test, a time limit can end the entire session if the locker fails;
it does not unlock viwm:

```sh
exec timeout --foreground --kill-after=5s 120s ./viwm --native -c foot
```

Run `swaylock` in foot, wait for its screen, and unlock using the local
swaylock/PAM configuration. Use a test session with no unsaved work;
the timeout still ends the session after unlocking if it is not exited manually.
The X121e showed the lock screen and accepted local authentication with the
previous opt-in version of the same lock implementation. Nested CI also
checks that losing a locker after it obtains the lock leaves the display black
and blocks application input. This is not a general security audit.

### Optional idle-lock test (no suspend)

Inside a foot window in the same disposable session, run this command.
Leave it idle for 15 seconds, authenticate in swaylock, then press **Ctrl+C**
in foot to stop the test:

```sh
swayidle -C /dev/null -w timeout 15 'swaylock --config /dev/null -f --color 224466'
```

This ignores existing swayidle and swaylock configs during the test. It
neither requests sleep nor registers a sleep hook. swayidle waits for the
swaylock command, whose daemonization in its ext-session-lock path follows
the compositor lock acknowledgment. If launching the locker fails before
it obtains the lock, the session may remain unlocked. Do not use this as a
security guarantee for suspend: a logind/elogind delay inhibitor expires
even if the lock command fails or never returns.

### Manual lock-and-suspend test

With no unsaved work, run the bundled script from foot in the same
supervised X121e session. Stop the idle-only test first so it cannot contend
for the lock. Do not run the script with sudo.

```sh
sh contrib/lock-and-suspend.sh
```

This explicitly asks elogind to suspend, only after swaylock acknowledges
the lock. A refused or failed lock does not request suspend. If elogind
denies suspend, unlock normally; the script does not unlock for you.
After waking, verify that the lock is still covering the desktop before
authenticating. The script does not manage lid events or requests from
other processes, and does not make lock and suspend an atomic operation.
It is not a swayidle `before-sleep` hook. Automatic suspend stays off.

## Persistent native session

Use the same local TTY and seat setup as the smoke test. This mode does not
have a 60-second timeout and stays alive after the startup client exits:

```sh
RUST_LOG=info ./viwm --native -c foot 2> ~/viwm-native.log
```

**Super+Enter** reopens the startup client if it is not running.
**Super+Shift+e** or confirmed **:exit** intentionally ends the session
and returns to the TTY. This also exits nested mode.
Plain **F12** remains available to applications in this mode; the smoke test
still uses F12 to quit. The standard **Ctrl+Alt+F1–F12** VT shortcuts still
work. Use only for supervised tests. Session locking is available in native mode;
automatic lock/suspend requires external policy. Display hotplug is not supported yet.


## Measuring idle CPU on X121e

Use the same X121e, power source, output mode and browser/background workload.
Run one compositor session at a time with one idle foot open and the screen
unlocked and on. Let startup activity settle. Keep hands off for each run:

```sh
# In viwm:
python3 contrib/sample-idle.py viwm $(pgrep -u "$(id -u)" -x viwm) > viwm-idle.json
# In river + kwm:
python3 contrib/sample-idle.py river-kwm $(pgrep -u "$(id -u)" -x 'river|kwm|kwm-status') > river-kwm-idle.json
```

Check that the PIDs are the current compositor and WM. If the river setup
runs a separate persistent helper other than `kwm-status`, include its PID in
the second command. Do not start a helper just to include it. The per-process
rows let one run report both the core and status-inclusive scopes. Leave fuzzel closed for this idle baseline; launcher latency needs
a different test. Repeat each capture before treating a small gap as real.

When reporting measurements, include `./viwm --version` for the binary
that was launched, so the JSON can be tied to the tested revision.

The sampler reads the explicit PIDs at the start and end of the 90-second
window. It reports CPU time as a percentage of one logical core, separates
CPU attributed to reaped children, and reads proportional set size (PSS)
once at the end. On kernels exposing the breakdown, `pss_anon_kib`,
`pss_file_kib`, and `pss_shmem_kib` distinguish anonymous, file-backed and
shared-memory PSS. The corresponding totals require that every sampled process
reported that field. Unavailable fields are `null`, not zero. This is not a
power, GPU or wakeup measurement, and unlisted live helpers are not counted.

### Initial core-only idle baseline (2026-12-21)

Maintainer-reported on ThinkPad X121e (Void Linux), one 90-second capture per
session, at 100 accounting ticks/s. The viwm executable was the packaged
`7833e3f` build of PR #39 (source tree identical to main `c905f60`).

| Processes sampled | Own CPU ticks | CPU (% of one core) | PSS at end (KiB) |
| --- | ---: | ---: | ---: |
| viwm, including its clock | 0 | 0.0000 | 37,185 |
| river + kwm | 52 (18 + 34) | 0.5778 | 46,838 |

Both observed zero reaped-child CPU ticks. The measured PSS difference was
9,653 KiB. Zero CPU ticks means no CPU time was recorded at this measurement
resolution, not that viwm used no CPU. This is a starting baseline before
adding more widgets, not a feature-equivalent comparison: the river run did
not include `kwm-status`, and neither run measures GPU work, power or wakeups.


### Follow-up idle sample (2026-12-21)

In a later maintainer-reported X121e sample after the #68 package, viwm ran
for 90.000531 s at 100 ticks/s and recorded 2 own ticks (0.0222% of one core),
0 reaped-child ticks, and 44,236 KiB PSS. The JSON did not include the build
SHA. This is 7,051 KiB more PSS than the initial viwm capture. Two isolated
samples cannot separate ordinary run-to-run variation from a regression or
attribute the increase to a particular mapping category.

### Native MVP idle sample (2026-12-22)

Maintainer-reported after the PR #89 package was provided and its widget hover
behavior was confirmed on the X121e. The report itself did not include
`--version`; the requested artifact was `5d4923d` (tree identical to main
`36d450c`). In the 90.000591 s capture at 100 ticks/s, the observed viwm
process used four own CPU ticks and zero reaped-child ticks.

| Processes sampled | Own CPU ticks | CPU (% of one core) | PSS at end (KiB) |
| --- | ---: | ---: | ---: |
| river + kwm (2026-12-21 reference) | 52 | 0.5778 | 46,838 |
| viwm (2026-12-22, after widget and IME work) | 4 | 0.0444 | 37,205 |

viwm's PSS breakdown: 17,496 KiB anonymous, 17,439 KiB file-backed and
2,270 KiB shared memory. Relative to the earlier core-only river+kwm
capture, the observed CPU time was about 92% lower and PSS about 21% lower.
These are single measurements taken on different days, not repeated paired
trials or a feature-equivalent whole-session comparison. No separate status
helper, IME, launcher, apps, power, GPU or wakeup data are included.
