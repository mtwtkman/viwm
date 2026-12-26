# Error handling

viwm is a single-process compositor. A panic in a callback can end every
client session. Keep the distinction between a valid absence, a recoverable
external error, and an internal invariant violation.

- Use `Option` when absence is normal (a removed surface, an expired offer,
  a missing optional service, or no matching window). Do not panic on an
  external client disappearing; use the protocol's error or cancellation
  when applicable.
- Use `Result` for fallible I/O, configuration, process launch, device
  operations, and rendering. Preserve the original error using `Error::source`;
  avoid converting it to a string just to wrap it in an I/O error.
  A domain-specific error type should be introduced when the caller needs
  different recovery or when operation context would otherwise be lost.
- Report actionable errors once, at the boundary that handles them.
  Missing optional services and rejected/cancelled client requests do not
  crash the compositor. Do not expose clipboard content, activation tokens,
  or other private client data in logs.
- Initialisation failures and display-wide transport failures exit through
  normal teardown. Native scanout or input-resume failures may use the
  existing multi-output recovery path; an arbitrary `NotFound` does not
  mean all connectors are absent. Do not recover from a fatal transport
  failure by repeatedly rebuilding KMS.
- Never acknowledge an unpresented lock frame, restore desktop input, or
  expose a previous desktop merely because a locked rendering operation
  failed. Fail closed.
- `expect` is appropriate for a true local invariant. For example, the
  keyboard/pointer are installed once on the compositor seat before input
  dispatch; mapped toplevel and workspace indices are resolved against the
  same single-threaded state. Describe assumptions at important boundaries.
  A poisoned lock is not an ordinary client disconnect; do not silently
  continue with potentially corrupted state. Tests may unwrap so that a
  violation fails the test. Do not mechanically replace every unwrap.
- Keep successful input/render paths free of new allocations, locks,
  threads and polling. Put diagnostic work on failure paths. New error
  branches should have a negative test where practical, and changes to
  native recovery should be verified on hardware as well as in CI.
