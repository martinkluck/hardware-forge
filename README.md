<div align="center">
  <img src="assets/icon.png" alt="HardwareForge Logo" width="96" height="96" />

  <h1>HardwareForge</h1>

  <p>
    <strong>Diagnóstico de hardware en tiempo real, pruebas de estrés nativas, salud SMART y optimización segura del sistema con rollback en 1 clic.</strong>
  </p>

  <p>
    Construida en <strong>Rust</strong> + <strong>GPUI</strong> (acelerada por GPU en Metal y DirectX/Vulkan) para <strong>macOS</strong> y <strong>Windows</strong>.
  </p>

  <p>
    <img src="https://img.shields.io/badge/Rust-Edition_2024-orange?logo=rust&logoColor=white" alt="Rust Edition 2024" />
    <img src="https://img.shields.io/badge/UI-GPUI_(GPU_Native)-22D3EE" alt="GPUI" />
    <img src="https://img.shields.io/badge/macOS-Apple_Silicon_%26_Intel-000000?logo=apple&logoColor=white" alt="macOS" />
    <img src="https://img.shields.io/badge/Windows-x64_%26_ARM64-0078D6?logo=windows&logoColor=white" alt="Windows" />
    <img src="https://img.shields.io/badge/Idiomas-ES_%7C_EN_%7C_PT--BR-10B981" alt="ES EN PT-BR" />
    <img src="https://img.shields.io/badge/License-MIT-64748B" alt="MIT License" />
  </p>
</div>

---

## ¿Para qué sirve HardwareForge?

**HardwareForge** reemplaza la necesidad de instalar 5 o 6 utilidades separadas (monitor de sensores, CrystalDiskInfo, herramienta de estrés de CPU/GPU/disco, script de tweaks y limpiador) por **una sola aplicación nativa, rápida y auditable**:

- **Entendé el estado real de tu equipo en segundos:** puntaje de salud (`0–100`), temperaturas, picos de sesión, presión de memoria, salud SMART de cada SSD/NVMe y procesos que consumen más CPU/RAM.
- **Detectá cuellos de botella y fallas reales:** estrés multi-hilo de CPU con detección de *thermal throttling*, compute shaders reales en GPU (Metal / Vulkan), integridad de RAM, velocidad real de disco sin caché del SO, latencia/Bufferbloat de red y test de periféricos.
- **Optimizá tu PC o Mac según cómo trabajás, sin miedo a romper nada:** aplicá perfiles prearmados (*Oficina Liviano*, *Oficina Pesado*, *Desarrollador*, *Gamer* o *Personalizado*) viendo exactamente qué comando del sistema se va a ejecutar — con **snapshot automático antes de cada cambio y rollback en 1 clic**.

---

## Funcionalidades principales

| Módulo | Qué incluye |
|---|---|
| **Telemetría en vivo (1 Hz)** | CPU global y por núcleo, frecuencia, RAM & Swap, multi-GPU, red en vivo, salud y ciclos de batería, **picos de sesión**, **grabación de telemetría a CSV** y cierre seguro de procesos top. |
| **Salud de Discos (SMART)** | Diagnóstico nativo estilo CrystalDiskInfo: desgaste %, temperatura, TBW/TBR, horas de uso, sectores reasignados/pendientes y tabla de atributos SMART (NVMe + SATA). |
| **Tests de Hardware y Periféricos** | Estrés de **CPU** (Rápido y Burn-in 30 s), **GPU Compute** real (Vulkan/Metal vía `blade-graphics`), integridad/ancho de banda de **RAM**, **Disco** secuencial + 4K IOPS sin caché (`F_NOCACHE` / `FILE_FLAG_NO_BUFFERING`), **Red + Bufferbloat + DNS Benchmark**, **Frame Pacing 60 Hz**, polling rate de mouse, teclado, píxeles muertos y audio estéreo L/R. |
| **Perfiles y Optimización Segura** | 5 perfiles (*Oficina Liviano*, *Oficina Pesado*, *Desarrollador*, *Gamer*, *Personalizado*), tabla diff *Actual vs Recomendado*, vista previa exacta de comandos y **Snapshots con Rollback en 1 clic**. |
| **Mantenimiento y Recuperación** | Auditor reversible de **Startup Apps**, limpiador seguro de cachés temporales y **Reparación del sistema en 1 clic** (Punto de restauración, DISM/SFC, reset de red y reset de Windows Update). |
| **Reportes y Portabilidad** | Exportación de reportes completos en **HTML** (listo para PDF) y **Markdown**, **Export/Import de configuración JSON** (sin credenciales) y **CLI Headless** para soporte IT y automatización. |
| **Experiencia de Usuario** | **Multi-idioma en vivo** (`Español`, `English`, `Português (BR)`), **Tema Oscuro / Claro** (contraste WCAG AA), accesos rápidos a Finder/Explorer y **Auto-Updater** con verificación SHA-256. |

---

## Soporte por sistema operativo

| Capacidad | macOS (Apple Silicon & Intel) | Windows (x64 & ARM64) |
|---|---|---|
| **Telemetría y Sensores** | CPU/RAM/Red, multi-GPU + núcleos, batería (ciclos + salud %), `memory_pressure` y throttling `pmset -g therm` | CPU/RAM/Red, multi-GPU + VRAM, batería WMI (ciclos + salud %), HWiNFO64 / `nvidia-smi`, detección Modern Standby (`S0ix`) |
| **SMART de Discos** | `diskutil` (disco raíz dinámico) + `ioreg` + `smartctl -j` | IOCTLs nativos Win32 sin herramientas externas (`NVMe Health Log 0x02` + `SMART_RCV_DRIVE_DATA`) |
| **GPU Compute Stress** | Shaders WGSL sobre **Metal** | Shaders WGSL sobre **Vulkan** |
| **Tweaks Reversibles** | `pmset`, DNS + flush, App Nap, `NSWindowResizeTime`, `com.apple.mouse.linear` | Ultimate Performance (fallback `S0ix`), HAGS, USB Suspend, Mouse Acceleration, `*EEE`/`*InterruptModeration`, MPO, Long Paths, Telemetría, Delivery Optimization, Hibernación |
| **Startup Apps & Limpieza** | `LaunchAgents` + `launchctl`, `TEMP`, `DiagnosticReports`, caché de Homebrew | `HKCU\...\Run`, `StartupApproved\Run`, `shell:Startup`, `TEMP`, `CrashDumps`, `D3DSCache` |
| **Elevación y Seguridad** | Sin root por defecto · `osascript` puntual · Token en **macOS Keychain** | Sin admin por defecto · UAC puntual · Token en **Windows Credential Manager** |

---

## Seguridad y Rollback por diseño

1. **Cero privilegios permanentes:** la app corre como usuario estándar y solo pide elevación nativa (`osascript` en macOS / UAC en Windows) cuando confirmás explícitamente un cambio que lo requiere.
2. **Transparencia total:** antes de ejecutar cualquier optimización, ves la lista exacta de comandos del SO (`pmset`, `networksetup`, `powercfg`, `Set-NetAdapterAdvancedProperty`, etc.).
3. **Rollback exacto en 1 clic:** antes de aplicar cambios se guarda un snapshot JSON del estado anterior para revertir exactamente a tu configuración original.
4. **Credenciales protegidas:** el token opcional de GitHub nunca se guarda en texto plano en `config.json`; se almacena en el llavero nativo del sistema (**Keychain** / **Credential Manager**) y todas las actualizaciones verifican `SHA256SUMS.txt` antes de tocar el disco.

---

## Modo CLI Headless (Automatización y Soporte IT)

Además de la interfaz gráfica, el mismo binario funciona desde terminal sin abrir ventana:

```bash
# Ver ayuda localizada según tu idioma (ES / EN / PT-BR)
hardware-forge --help

# Diagnóstico completo (telemetría + SMART + pruebas rápidas) en JSON
hardware-forge --diagnose --json

# Exportar reporte técnico en HTML o Markdown directamente a disco
hardware-forge --export-report ./reporte-equipo.html
hardware-forge --export-report ./reporte-equipo.md

# Auditar qué cambiaría un perfil sin modificar el sistema
hardware-forge --profile-diff developer --json
```

---

## Instalación

Descargá la última versión desde la pestaña **[Releases](https://github.com/martinkluck/hardware-forge/releases)**:

- **macOS (Apple Silicon e Intel):** `HardwareForge-macos-universal.dmg` (arrastrá `HardwareForge.app` a `Aplicaciones`). También hay `.dmg` individuales para `arm64` y `x86_64`.
- **Windows (x64):** `HardwareForge-windows-x86_64-setup.exe` (instalador con Menú Inicio y desinstalador) o `HardwareForge-windows-x86_64.zip` (portable).
- **Windows (ARM64 / Snapdragon):** `HardwareForge-windows-arm64.zip`.

---

## Desarrollo local

```bash
# Compilar y abrir la app en modo release
cargo run --release

# Validación completa (formato, linter estricto, tests unitarios + E2E y docs)
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
cargo doc --no-deps --open
```

> **Nota macOS (Xcode 16/26+):** si al compilar localmente `gpui` indica falta del compilador `metal`, instalalo una sola vez con `xcodebuild -downloadComponent MetalToolchain`.

## Publicar un nuevo Release

- **Automático al mergear a `main`:** actualizá `version` en [Cargo.toml](Cargo.toml) y mergeá a `main`. El workflow [Release](.github/workflows/release.yml) crea el tag `vX.Y.Z`, compila macOS (`arm64`, `x86_64` y `.dmg`/`.app.zip` universal) + Windows (`x86_64`, `arm64` e instalador Inno Setup), genera `SHA256SUMS.txt` y publica el Release.
- **Manual:** *Actions → Release → Run workflow* ingresando la versión semántica (ej. `0.8.0`).

Más detalles técnicos en [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).
