# viwm

A minimal, modal Wayland compositor inspired by Vim, written in Rust using Smithay.

Customize by editing source and rebuilding. No plugin system or runtime configuration framework.

Status: early development; not yet usable.

## Nested smoke test

Install Rust, Wayland, EGL/GLES and xkbcommon development libraries, and foot. From an existing Wayland session run:

```sh
cargo run --release -- -c foot
```

Check terminal rendering, typing, pointer clicks and scrolling. Close the host window to exit. This is a temporary baseline adapted from Smithay v0.7.0 Smallvil (MIT; see LICENSE-SMITHAY). It still uses the upstream floating grabs and continuous redraw; neither is the intended production design. Native DRM and modal tiling are not implemented yet.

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
