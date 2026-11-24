# Arquitectura de HardwareForge

HardwareForge sigue principios de módulos profundos y minimalismo técnico (sin sobre-ingeniería ni capas passthrough): un único crate binario con un seam claro por sistema operativo.

## Mapa de módulos (`src/`)

| Módulo | Responsabilidad |
|---|---|
| `platform/` | Trait `SystemAdapter` (único seam OS) + implementaciones reales `macos.rs` y `windows.rs` + `FakeSystemAdapter` para tests. |
| `hardware/` | `TelemetryCollector` sobre `sysinfo`, ring buffers de historial y cálculo determinístico del Health Score. |
| `benchmarks/` | Suite de pruebas activas cancelables (CPU, RAM, Disco con `tempfile`, GPU Vulkan/Metal, Red TCP/DNS, Frame Pacing). |
| `profiles/` | Definición de *Oficina Liviano*, *Oficina Pesado*, *Desarrollador*, *Gamer* y *Personalizado* (validado), y motor de diff `evaluate_profile`. |
| `optimizer/` | Persistencia de `ConfigSnapshot` en JSON, ejecución de planes y rollback exacto en 1 clic. |
| `updater/` | Cliente HTTP (`reqwest` + `rustls`) contra GitHub Releases privado, comparación `semver`, verificación `sha2` y reemplazo vía `self-replace`. |
| `config.rs` | Carga/guardado de preferencias de usuario (`0600` en Unix) y resolución del token de actualización en runtime. |
| `ui/` | Aplicación nativa **GPUI** con paleta oscura técnica (`theme.rs`), componentes (`components.rs`), estado con snapshots `Arc` (`mod.rs`) y 7 vistas modulares (`dashboard.rs`, `disks_view.rs`, `tests_view.rs`, `profiles_view.rs`, `maintenance_view.rs`, `snapshots_view.rs`, `settings_view.rs`). |

## Flujo de aplicación y rollback

1. `profiles::evaluate_profile` compara el perfil elegido contra `SystemAdapter::read_system_state()`.
2. `SystemAdapter::build_apply_plan` genera los comandos exactos (`pmset`, `networksetup`, `powercfg`, `Set-NetAdapterAdvancedProperty`, etc.) y los muestra al usuario antes de ejecutar nada.
3. `optimizer::apply_changes` persiste el `ConfigSnapshot` en disco **antes** de ejecutar el plan.
4. `SystemAdapter::execute_plan` ejecuta primero los ajustes de usuario (`requires_elevation: false`) en su contexto real y solicita elevación nativa una sola vez únicamente para el lote elevado.
5. `optimizer::rollback_snapshot` reconstruye los cambios inversos desde `previous_state` y los aplica con el mismo flujo auditable.
