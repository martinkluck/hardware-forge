# HardwareForge

Aplicación de escritorio multiplataforma (**macOS** y **Windows**) construida en **Rust** + **GPUI** para diagnóstico en tiempo real de hardware, pruebas activas de estabilidad/estrés, diagnóstico SMART de discos y optimización del sistema por perfiles de rendimiento con rollback en 1 clic.

## Características principales

- **Telemetría en vivo (1 Hz) + detalles interactivos**: CPU (global, por núcleo y frecuencia), RAM & Swap, discos, tráfico de red, temperatura máxima, multi-GPU, batería (salud % y ciclos en macOS y Windows WMI), procesos top (con cierre seguro confirmado) y **Health Score (0–100)**.
- **Diagnóstico SMART de Discos (estilo CrystalDiskInfo)**:
  - **Windows**: IOCTLs nativos Win32 (`NVMe Health Log 0x02` y `SMART_RCV_DRIVE_DATA` SATA/ATA) sin herramientas externas.
  - **macOS**: inspección de discos físicos vía `diskutil` + `ioreg` (y `smartctl -j` si está instalado).
- **Pruebas activas de hardware + Suite Workstation Pesada + Periféricos**:
  - **CPU**: estrés multi-hilo determinístico y detección de caídas por *thermal throttling* (Modos Rápido y Burn-in).
  - **GPU Compute (Vulkan/Metal)**: compute shaders FP32 FMA reales vía `blade-graphics` con medición de GFLOPS/TFLOPS y drift térmico.
  - **RAM**: verificación de integridad por patrones alternos (`0xAA55` / `0x55AA`) y ancho de banda sostenido (GB/s).
  - **Disco**: lectura/escritura secuencial y aleatoria 4K (IOPS) evadiendo caché del SO (`F_NOCACHE` en macOS / `FILE_FLAG_NO_BUFFERING` + `FILE_FLAG_WRITE_THROUGH` en Windows).
  - **Red y DNS**: latencia TCP multi-destino, jitter, pérdida, Bufferbloat bajo carga y benchmark comparativo de servidores DNS.
  - **Frame Pacing y Periféricos**: presupuesto de cuadro 60 Hz, polling rate de mouse, test de teclado, píxeles muertos y canales de audio L/R.
  - **Reportes**: exportación en **Markdown** y **HTML** listo para imprimir/PDF, más historial de deltas "Antes vs Después".
- **Perfiles de rendimiento y Tweaks reversibles**:
  - **Oficina Liviano**, **Oficina Pesado**, **Desarrollador**, **Gamer** y **Personalizado** (editable y exportable en JSON).
  - Tweaks nativos reversibles para Windows (Ultimate Performance con fallback S0ix, HAGS, USB Selective Suspend, Mouse Acceleration, MPO, Long Paths, Delivery Optimization, Telemetría, etc.) y macOS (`pmset`, DNS, App Nap, `NSWindowResizeTime`, `com.apple.mouse.linear`).
- **Mantenimiento y Recuperación en 1 clic**:
  - Auditor reversible de Startup Apps (`LaunchAgents` + `launchctl` en macOS; `HKCU\...\Run`, `StartupApproved\Run` y `shell:Startup` en Windows).
  - Limpiador seguro de cachés temporales (`TEMP`, `DiagnosticReports`, `Homebrew`, `CrashDumps`, `D3DSCache`).
  - Reparación de sistema en 1 clic (Punto de restauración, DISM/SFC, reset de pila de red, reset de Windows Update).
- **Seguridad y Rollback en 1 clic**:
  - Corre sin privilegios de administrador; solicita elevación nativa (`osascript` / UAC) solo al confirmar cambios.
  - Guarda automáticamente un snapshot JSON antes de cada cambio para revertir al estado exacto anterior.
  - Almacena el token opcional de GitHub en el llavero nativo del SO (**macOS Keychain / Windows Credential Manager**) en lugar de texto plano.
- **Auto-Updater para Releases Privados**:
  - Consulta GitHub Releases con verificación obligatoria de `SHA256SUMS.txt`; actualiza el bundle `.app` completo en macOS (`HardwareForge-macos-universal.app.zip`) y reemplaza atómicamente el `.exe` en Windows (`x86_64` y `arm64`).

## Desarrollo local

```bash
# Compilar y ejecutar en modo release
cargo run --release

# Ejecutar tests, linter y documentación
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
cargo doc --no-deps --open
```

## Publicar una nueva versión

- **Automático al mergear a `main`**: actualizá `version` en `Cargo.toml` y mergeá a `main` — el workflow `Release` crea el tag `vX.Y.Z`, compila macOS (`arm64`, `x86_64` y `.dmg`/`.app.zip` universal) + Windows (`x86_64`, `arm64` e instalador Inno Setup), genera `SHA256SUMS.txt` y publica el Release.
- **Manual desde GitHub**: pestaña *Actions → Release → Run workflow* indicando la versión semántica (ej. `0.7.0`).
