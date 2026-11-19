//! HardwareForge binary entry point.
//!
//! Starts the GPUI desktop application. Pass `--version` to print the compiled
//! version and exit without opening a window (useful for CI smoke checks).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    if std::env::args().any(|arg| arg == "--version" || arg == "-V") {
        println!(
            "HardwareForge {} ({})",
            hardware_forge::updater::CURRENT_VERSION,
            hardware_forge::platform::PlatformKind::current().label()
        );
        return;
    }

    hardware_forge::ui::run_gui();
}
