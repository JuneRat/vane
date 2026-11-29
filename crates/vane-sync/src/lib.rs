//! `vane-sync` — netdisk-to-local synchronisation engine for Vane.
//!
//! Implements the bounded BFS full scan with page-level checkpoints, the
//! eight-step pipeline, write-ahead intents, non-clobbering moves, the
//! four-gate delete budget, POSIX atomic writes under `dirfd`, and the
//! debounced media-server refresh notifications (docs/architecture.md §6).
