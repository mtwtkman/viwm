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

This opens a seat, inspects DRM devices through libseat, and selects the first
connected output with a compatible CRTC and mode, preferring the advertised
preferred mode. It initializes Smithay's DRM device without disabling
connectors, reports whether atomic KMS is available (otherwise legacy), and
initializes GBM, EGL and a GLES renderer, creates a DRM surface and scanout
buffer, and releases the device before exiting. It does not present a frame,
start a compositor or launch a client. Missing compatible outputs or device
access failures return a nonzero exit status.
