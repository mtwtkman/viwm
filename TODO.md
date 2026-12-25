# Development roadmap

## Next: slim modal Sway-like WM

Goal: retain Sway workflows actually used by the maintainer while keeping independent modal control, Ex commands, simple startup-only config + init, and low idle overhead. These are planned changes, not current capabilities.

- [x] Centralize WM operations as typed internal actions shared by direct and modal keys and Ex commands (Swaymsg-inspired separation, no CLI/IPC). Parse a startup-only action-to-key map, e.g. `focus_left = Super+h`, `move_window_left = Super+Ctrl+h`; replace mandatory Super+w prefix for frequent actions with direct configurable Super chords. Preserve Normal/Insert/Command, Ex entry, client key forwarding, lock and TTY safety. Test parsing, conflict detection, matching, defaults, dispatch and physical keys; no runtime parsing/monitoring.
- [ ] Design a single global workspace model (Sway-style numbered workspaces, one visible workspace per enabled output, remembered focus, switching/moving windows between workspaces). Replace the independent top-level tab model; migrate the current :tab command to :ws for workspace launch. Keep workspace switching/moving distinct from tab commands. Global numbered selection/move and :ws launcher; number-only toolbar. Transitional local navigation remains until inner tabs are implemented. Preserve windows, lock isolation, and output association through hotplug/disable/re-enable. Validate primary/initial output UX as part of workspace startup, with graceful fallback if a preferred output is absent.
- [ ] Add Vim-style tab pages within each numbered workspace, always at least one page, each with its own tiled split tree and remembered focus. :tab/Super+t launches in a new page; :sp/:vsp and ordinary launches tile the current page; gt/gT cycle pages, not workspaces. Show [current/total] only with multiple pages. Fullscreen is per focused window on the current page's output; restore previous layout on exit. Keep explicit workspace and page movement separate.
- [ ] Add minimal floating support: explicit toggle, focus/move/resize, and startup-config exact app_id rules for applications that should default to floating. Preserve window state when switching layouts; avoid a general rule engine.
- [ ] Verify the new model in nested CI (configurable keys, focus, workspace switching/moving, tabbed layout, fullscreen, float rules, lock, output hotplug) and on real machines. Repeat feature-equivalent single-output idle CPU/PSS measurement on X121e; retain event-driven rendering, no background polling/extra worker for unused features or custom keybindings, and multi-monitor opt-in.

## Historical native MVP milestones

Track implementation in issue #2 until native MVP; use separate issues for later milestones as needed. CI green is required for each increment. Hardware validation is separate.

- [x] Native dependencies, seat discovery, DRM access.
- [x] KMS resource inspection (merged; hardware validation pending).
- [x] Select connected output, compatible CRTC and preferred mode (merged; hardware validation pending).
- [x] Initialize DRM device with atomic/legacy KMS fallback (merged; hardware validation pending).
- [x] Initialize GBM/EGL/GLES (merged; hardware validation pending).
- [x] Initialize DRM surface and scanout buffer (merged; hardware validation pending).
- [x] Publish a downloadable x86-64 glibc release binary.
- [x] X121e: verify native pointer input and Ctrl+Alt+Fn TTY switching (maintainer report).
- [ ] Investigate Smithay's atomic KMS restore warning on exit if it recurs.
- [x] X121e: keep `--native` running, close and reopen foot, and verify the intentional exit (maintainer report).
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
- [x] Compare core-only idle CPU/PSS with river+kwm on X121e (maintainer samples on December 21 and 22; historical measurements).
- [ ] Optional follow-up: repeated feature-equivalent whole-session comparison, including persistent helpers, and launcher latency.
- [ ] Assess remaining compatibility scope separately; XWayland, multi-output and hotplug are not part of the validated single-output MVP.

Update this checklist when milestones are verified, not merely implemented. Keep AGENTS.md as the development contract.
