//! `vane-proxy` — Emby / Jellyfin reverse proxy and `/p/` resolver front end.
//!
//! Defines the `LinkResolver` port and implements the `/p/{driver}/{segment}`
//! parsing route, the multi-instance 302 reverse proxy with two-layer
//! authorization and WebSocket pass-through. Zero DB / driver coupling: every
//! lookup is delegated to `LinkResolver` (docs/architecture.md §3–§4).
