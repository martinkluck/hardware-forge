//! HardwareForge binary entry point.
//!
//! Launches the GPUI desktop application by default, or executes headless CLI
//! diagnostic modes (`--help`, `--version`, `--diagnose`, `--export-report`,
//! `--profile-diff`, `--read-smart`) without opening a window.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    if let Some(exit_code) = hardware_forge::cli::run_cli(std::env::args().skip(1)) {
        if exit_code != 0 {
            std::process::exit(exit_code);
        }
        return;
    }

    hardware_forge::ui::run_gui();
}
