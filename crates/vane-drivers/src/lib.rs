//! `vane-drivers` — storage driver abstraction for Vane.
//!
//! Defines the `StorageDriver` trait, `DriverCapabilities`, `DriverError`,
//! `DriverRegistry` and the concrete netdisk adapters (`p115` is the Phase 1
//! launch driver). Zero DB coupling (AGENTS.md §2, docs/architecture.md §1.3).
