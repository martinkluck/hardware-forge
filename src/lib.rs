//! # HardwareForge
//!
//! Cross-platform hardware diagnostics, active stress testing, and performance
//! profile optimizer for **macOS** and **Windows**, built in Rust with **GPUI**.
//!
//! ## Architecture
//! - [`platform`]: Single OS seam (`SystemAdapter`) with native macOS and Windows
//!   implementations plus a deterministic fake adapter for tests.
//! - [`hardware`]: Live 1 Hz telemetry collector, ring-buffer history, and Health Score.
//! - [`benchmarks`]: Active CPU, RAM, Disk, Network, and Frame-Pacing diagnostic tests.
//! - [`profiles`]: *Oficina Liviano*, *Oficina Pesado*, and *Gamer* recommendation engine.
//! - [`optimizer`]: Automatic pre-apply JSON snapshots and 1-click rollback.
//! - [`updater`]: Private GitHub Releases auto-updater with SHA-256 verification.
//! - [`i18n`]: Compile-time Spanish, English, and Brazilian Portuguese localization.
//! - [`ui`]: Precision telemetry GPUI desktop interface.

pub mod benchmarks;
pub mod cli;
pub mod config;
pub mod hardware;
pub mod i18n;
pub mod maintenance;
pub mod optimizer;
pub mod platform;
pub mod profiles;
pub mod ui;
pub mod updater;
