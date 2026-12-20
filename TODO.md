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
- [x] X121e: verify the blue test frame, native foot display, text input and TTY return via `exit` (maintainer report).
- [ ] X121e: verify pointer input and the F12 exit shortcut; investigate Smithay's atomic KMS restore warning on exit.
- [ ] Implement persistent native session pause/resume and VT switching (the smoke exits on seat loss).
- [ ] Modal binary split layout, tab pages, toolbar and command palette.
- [ ] Session startup script (external processes only).
- [ ] ext-session-lock-v1 and ext-idle-notify-v1; invoke swaylock, use swayidle and elogind; fail closed on locker crash. Required before daily use.
- [ ] Compare resource use with river+kwm+fuzzel; assess remaining compatibility scope.

Update this checklist when milestones are verified, not merely implemented. Keep AGENTS.md as the development contract.
