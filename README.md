# HardwareForge

Aplicación de escritorio multiplataforma (**macOS** y **Windows**) construida en **Rust** + **GPUI** para diagnóstico en tiempo real de hardware, pruebas activas de estabilidad/estrés y optimización del sistema por perfiles de rendimiento con rollback en 1 clic.

## Características principales

- **Telemetría en vivo (1 Hz)**: CPU (global y frecuencia), RAM & Swap, discos, tráfico de red, temperatura máxima, GPU, batería/SMART y **Health Score (0–100)** con barras estilo osciloscopio aceleradas por GPU.
- **Pruebas activas de hardware**:
  - **CPU**: estrés multi-hilo determinístico y detección de caídas por *thermal throttling*.
  - **RAM**: verificación de integridad por patrones alternos (`0xAA55` / `0x55AA`) y ancho de banda sostenido (GB/s).
  - **Disco**: lectura/escritura secuencial (MB/s) y lectura aleatoria 4K (IOPS) con limpieza automática garantizada vía RAII.
  - **Red**: latencia TCP multi-destino (`1.1.1.1`, `8.8.8.8`, `9.9.9.9`), jitter, pérdida y tiempo de resolución DNS.
  - **Frame Pacing**: estabilidad de temporizador del sistema y presupuesto de cuadro de 16.67 ms (60 Hz).
- **Perfiles de rendimiento con diff y comandos auditables**:
  - **Oficina Liviano**: eficiencia energética, silencio térmico y duración de batería.
  - **Oficina Pesado**: respuesta sostenida sin throttling para Excel pesados, macros y Word extensos.
  - **Desarrollador**: alto rendimiento sostenido, cero suspensión AC, red sin cortes y prioridad equitativa de CPU (sin estrangular Docker, compiladores ni watchers en segundo plano).
  - **Gamer**: mínima latencia de red/sistema, cero ahorro agresivo en placa de red y máxima prioridad en primer plano.
- **Seguridad y Rollback en 1 clic**:
  - Corre sin privilegios de administrador; solo solicita elevación nativa (`osascript` en macOS / UAC en Windows) al confirmar cambios.
  - Guarda automáticamente un snapshot JSON antes de cada cambio para revertir exactamente al estado anterior.
- **Auto-Updater para Releases Privados**:
  - Consulta GitHub Releases mediante un Fine-Grained PAT de solo lectura (`Contents: Read`), verifica `SHA256SUMS.txt` antes de tocar el disco y reemplaza el binario de forma atómica.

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

## Auto-actualización con repositorio privado

Para que los binarios puedan descargar nuevas versiones desde este repositorio privado:

1. Creá un **Fine-Grained Personal Access Token** en GitHub limitado únicamente a este repositorio con permiso **Contents: Read-only**.
2. Opción A (embebido en builds de CI): cargalo en GitHub → *Settings → Secrets and variables → Actions* con el nombre `UPDATE_READ_TOKEN`.
3. Opción B (local por máquina): agregalo en el archivo `config.json` indicado en la vista **Actualizaciones** de la app:
   ```json
   {
     "active_profile": "HeavyOffice",
     "github_token": "github_pat_...",
     "auto_check_updates": true
   }
   ```

## Publicar una nueva versión

- **Automático desde GitHub**: pestaña *Actions → Release → Run workflow* eligiendo `patch`, `minor` o `major` (actualiza `Cargo.toml`, crea el tag `vX.Y.Z`, compila macOS arm64/x86_64 + Windows x86_64, genera `SHA256SUMS.txt` y publica el Release).
- **Manual vía git tag**: `git tag v0.2.0 && git push origin v0.2.0`.
