# Development roadmap

Track implementation in issue #2 until native MVP; use separate issues for later milestones as needed. CI green is required for each increment. Hardware validation is separate.

- [x] Nested compositor smoke test (maintainer report).
- [x] Native dependencies, seat discovery, DRM access.
- [x] KMS resource inspection (merged; hardware validation pending).
- [x] Select connected output, compatible CRTC and preferred mode (merged; hardware validation pending).
- [x] Initialize DRM device with atomic/legacy KMS fallback (merged; hardware validation pending).
- [x] Initialize GBM/EGL/GLES (merged; hardware validation pending).
- [x] Initialize DRM surface and scanout buffer (merged; hardware validation pending).
- [x] Implement native test-frame presentation (merged; hardware validation pending).
- [x] X121e: verify the blue test frame, native foot display, text input and TTY return via `exit` and F12 (maintainer report).
- [x] Build a downloadable x86-64 glibc smoke binary; verify loading on Void in CI.
- [x] X121e: verify native pointer input and Ctrl+Alt+Fn TTY switching (maintainer report).
- [ ] Investigate Smithay's atomic KMS restore warning on exit if it recurs.
- [x] X121e: keep `--native` running past the smoke timeout, close and reopen foot, and verify the intentional exit (maintainer report).
- [x] Single-output binary tiling: split focused tile, reflow on resize, and expand siblings on close (nested test).
- [x] Normal/Insert switch and directional h/j/k/l focus (nested test).
- [x] One-shot v/s split direction override (nested test).
- [x] Directional tile swaps in Normal mode (nested test).
- [x] Directional tile resize in Normal mode (nested test).
- [x] Independent tab pages with remembered focus (nested test).
- [x] Basic toolbar with mode and active tab (nested rendering test).
- [x] Focused window title in the toolbar (nested rendering test).
- [x] X121e: verify the toolbar clock updates across a minute boundary without input (maintainer report).
- [x] X121e: show the local date while hovering over the toolbar clock (maintainer report).
- [x] X121e: verify battery capacity and the charging transition from power-supply events (maintainer report).
- [x] X121e: Wi-Fi link status follows disconnect/reconnect (maintainer report).
- [x] X121e: volume and mute icons follow changes from wpctl (maintainer report).
- [x] X121e: physical audio keys and existing keyd remap work (maintainer report).
- [x] X121e: Bluetooth radio blocked/unblocked icon (maintainer report).
- [x] X121e: memory usage, 1-minute load and CPU-temperature widgets display (maintainer report; sampling cadence and hidden-state scheduling covered by CI).
- [x] X121e: toolbar hover details restore focused title on departure (maintainer report).
- [x] X121e: fuzzel command palette with :app, :sp, :vsp and :tab placement; actual mapped application receives focus and Insert mode (maintainer report).
- [x] X121e: Vim-like tab cycling, close commands, focus wrapping, direct command entry, resize and equalization (maintainer report).
- [x] X121e: Fcitx5/Mozc Japanese text input and CapsLock-to-Ctrl with XKB options (maintainer report).
- [x] Session startup script (nested test and X121e maintainer report).
- [x] ext-idle-notify-v1 for swayidle (nested test and X121e maintainer report).
- [x] Validate native presentation tracking and input gating on the first frame after VT resume (X121e maintainer report).
- [x] Gate the desktop render/input path and validate an opaque fallback in nested CI.
- [x] X121e: see the actual swaylock screen and authenticate successfully in the supervised native experiment (maintainer report).
- [x] X121e: verify that swayidle starts the locker after an idle timeout (maintainer report).
- [x] X121e: lock, explicitly suspend, then authenticate and return to the same foot session (maintainer report).
- [x] ext-session-lock-v1 with external swaylock, swayidle and explicit elogind lock-and-suspend helper (X121e maintainer report); locker-loss fail-closed behavior verified in nested CI. Automatic suspend remains out of scope.
  - Do not advertise the lock global until a compositor can validate unlock authority against the active lock object and accept surfaces only from that locker.
  - Confirm lock only after the frame covering the output is presented, never on queue submission or completion of an earlier desktop frame. Recreate the protected output after a VT handoff.
  - While pending or locked, never draw regular windows, title text, or popups; route input and selection away from regular applications. If the locker disappears, remain opaque and block application input.
  - Lock lifecycle and input isolation are covered by nested CI. Do not enable automatic suspend based on a timeout alone.
- [x] X121e: standard native entry point exposes the same lock support without the former opt-in flag (maintainer report).
- [x] Compare core-only idle CPU/PSS with river+kwm on X121e (maintainer samples on December 21 and 22; README records scope and limitations).
- [ ] Optional follow-up: repeated feature-equivalent whole-session comparison, including persistent helpers, and launcher latency.
- [ ] Assess remaining compatibility scope separately; XWayland, multi-output and hotplug are not part of the validated single-output MVP.

Update this checklist when milestones are verified, not merely implemented. Keep AGENTS.md as the development contract.
