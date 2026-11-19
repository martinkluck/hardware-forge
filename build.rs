//! Build script that embeds the HardwareForge icon and version metadata into
//! the Windows `.exe` so Explorer, the taskbar, and Alt-Tab show our bespoke mark.

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");

    #[cfg(target_os = "windows")]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("ProductName", "HardwareForge");
        res.set(
            "FileDescription",
            "HardwareForge — Diagnóstico de Hardware y Perfiles de Rendimiento",
        );
        if let Err(err) = res.compile() {
            println!("cargo:warning=Could not embed Windows icon resource: {err}");
        }
    }
}
