//! Startup orchestration helpers — extracted from `main()`. Each submodule
//! covers one phase of boot; `main.rs` calls them in order.

pub mod legacy_import;
pub mod tasks;
pub mod ui_setup;
