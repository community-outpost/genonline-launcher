# accesskit_windows 0.35.3, patched

This is accesskit_windows 0.35.3 as published on crates.io (AccessKit commit
6d0a5fef47a2b4a4395b8689eb6db9d35874f7f8, `adapters/windows`), used through `[patch.crates-io]` in
the launcher's Cargo.toml. One change: `QueuedEvents::raise` in `src/adapter.rs` drops an event
that UI Automation refuses instead of unwrapping the error.

Why: on some Windows installations `UiaRaiseAutomationPropertyChangedEvent` returns E_INVALIDARG
("propertyId unknown") for a property that system does not know, and the unwrap panicked the
launcher (2026.12.7, GlitchTip issue 4236).

Remove this folder and the patch entry once an accesskit_windows release handles the error.
