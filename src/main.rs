//! HardwareForge binary entry point.
//!
//! Starts the GPUI desktop application. Pass `--version` to print the compiled
//! version and exit without opening a window (useful for CI smoke checks).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|arg| arg == "--version" || arg == "-V") {
        println!(
            "HardwareForge {} ({})",
            hardware_forge::updater::CURRENT_VERSION,
            hardware_forge::platform::PlatformKind::current().label()
        );
        return;
    }

    if let Some(pos) = args.iter().position(|a| a == "--read-smart")
        && let Some(out_path) = args.get(pos + 1)
    {
        if let Err(err) = hardware_forge::hardware::smart::write_smart_report_to_file(
            std::path::Path::new(out_path),
        ) {
            eprintln!("{err:#}");
            std::process::exit(1);
        }
        return;
    }

    hardware_forge::ui::run_gui();
}
