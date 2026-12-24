//! Cross-platform operating system abstraction seam.
//!
//! This module defines [`SystemAdapter`], the single seam separating platform-agnostic
//! profile evaluation, diffing, and rollback logic from OS-specific inspection and
//! command execution (`macos` and `windows`).
//!
//! Keeping this seam narrow allows every profile rule and rollback flow to be tested
//! deterministically with a fake adapter without mutating the host machine.

#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "windows")]
pub mod windows;

use crate::i18n::Locale;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::net::IpAddr;

/// Parses a comma-separated list of DNS IP addresses, rejecting any non-IP token.
/// Returns `Ok(Vec::new())` for `"system"` or empty strings (meaning DHCP / OS default).
pub fn parse_valid_dns_ips(raw: &str) -> Result<Vec<IpAddr>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("system") {
        return Ok(Vec::new());
    }
    let mut ips = Vec::new();
    for token in trimmed.split(',') {
        let part = token.trim();
        if part.is_empty() {
            continue;
        }
        let ip: IpAddr = part
            .parse()
            .map_err(|_| anyhow::anyhow!("Dirección IP DNS inválida: '{part}'"))?;
        ips.push(ip);
    }
    if ips.is_empty() {
        anyhow::bail!("Lista de servidores DNS vacía");
    }
    Ok(ips)
}

/// Operating system family targeted by HardwareForge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlatformKind {
    MacOs,
    Windows,
    Unsupported,
}

impl PlatformKind {
    /// Returns the compile-time host platform.
    pub fn current() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self::MacOs
        }
        #[cfg(target_os = "windows")]
        {
            Self::Windows
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            Self::Unsupported
        }
    }

    /// Human-readable platform label.
    pub fn label(self) -> &'static str {
        match self {
            Self::MacOs => "macOS",
            Self::Windows => "Windows",
            Self::Unsupported => "Unsupported OS",
        }
    }
}

/// Identifies a tunable OS setting managed by HardwareForge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SettingKey {
    /// Active OS power scheme / power mode (e.g., Balanced, High/Ultimate Performance, Low Power).
    PowerMode,
    /// Display & system sleep policy while plugged into AC power (minutes, 0 = never).
    AcSleepMinutes,
    /// Active DNS resolver list on the primary network interface.
    DnsServers,
    /// Network adapter power-saving features (EEE / Wi-Fi power saving).
    NetworkPowerSaving,
    /// Low-latency TCP / network responsiveness tuning.
    NetworkLowLatency,
    /// OS Game Mode / background throttling reduction for interactive workloads.
    GameMode,
    /// Foreground application CPU scheduling priority.
    ForegroundPriority,
    /// USB Selective Suspend while on AC power (prevents mouse/DAC micro-drops).
    UsbSelectiveSuspend,
    /// Windows Hardware-Accelerated GPU Scheduling (HAGS).
    GpuHardwareScheduling,
    /// Mouse acceleration ("Enhance Pointer Precision" on Windows).
    MouseAcceleration,
    /// Windows Update Delivery Optimization P2P bandwidth sharing.
    DeliveryOptimization,
    /// Windows Store / UWP apps allowed to run in the background.
    BackgroundApps,
    /// Windows diagnostic telemetry (`AllowTelemetry` + `DiagTrack`).
    WindowsTelemetry,
    /// Windows Hibernation (`hiberfil.sys`) on Desktop PCs (automatically `n/a` on laptops).
    Hibernation,
    /// Windows Win32 Long Paths (>260 characters) for dev toolchains and deep repos.
    LongPathsEnabled,
    /// Windows 11 "End Task" right-click shortcut on the taskbar.
    EndTaskOnTaskbar,
    /// Bing web search suggestions inside the Windows Start menu.
    BingStartSearch,
    /// Windows DWM Multiplane Overlay (MPO) — toggleable for GPU flicker/stutter troubleshooting.
    MultiplaneOverlay,
}

impl SettingKey {
    /// All managed setting keys in canonical order (used for manual baseline snapshots).
    pub const ALL: [SettingKey; 18] = [
        Self::PowerMode,
        Self::AcSleepMinutes,
        Self::DnsServers,
        Self::NetworkPowerSaving,
        Self::NetworkLowLatency,
        Self::GameMode,
        Self::ForegroundPriority,
        Self::UsbSelectiveSuspend,
        Self::GpuHardwareScheduling,
        Self::MouseAcceleration,
        Self::DeliveryOptimization,
        Self::BackgroundApps,
        Self::WindowsTelemetry,
        Self::Hibernation,
        Self::LongPathsEnabled,
        Self::EndTaskOnTaskbar,
        Self::BingStartSearch,
        Self::MultiplaneOverlay,
    ];

    /// High-level category localized for `locale`.
    pub fn category_for(self, locale: Locale) -> &'static str {
        match self {
            Self::PowerMode
            | Self::AcSleepMinutes
            | Self::UsbSelectiveSuspend
            | Self::Hibernation => match locale {
                Locale::Es => "Energía",
                Locale::En => "Power",
                Locale::PtBr => "Energia",
            },
            Self::DnsServers
            | Self::NetworkPowerSaving
            | Self::NetworkLowLatency
            | Self::DeliveryOptimization => match locale {
                Locale::Es => "Red",
                Locale::En => "Network",
                Locale::PtBr => "Rede",
            },
            Self::GameMode
            | Self::ForegroundPriority
            | Self::GpuHardwareScheduling
            | Self::MultiplaneOverlay
            | Self::MouseAcceleration => match locale {
                Locale::Es => "Sistema y GPU",
                Locale::En => "System & GPU",
                Locale::PtBr => "Sistema e GPU",
            },
            Self::BackgroundApps
            | Self::WindowsTelemetry
            | Self::LongPathsEnabled
            | Self::EndTaskOnTaskbar
            | Self::BingStartSearch => match locale {
                Locale::Es => "Windows / Privacidad",
                Locale::En => "Windows / Privacy",
                Locale::PtBr => "Windows / Privacidade",
            },
        }
    }

    /// High-level category used to group recommendations in the UI.
    pub fn category(self) -> &'static str {
        self.category_for(Locale::Es)
    }

    /// Human-readable title localized for `locale`.
    pub fn title_for(self, locale: Locale) -> &'static str {
        match (self, locale) {
            (Self::PowerMode, Locale::Es) => "Plan de energía",
            (Self::PowerMode, Locale::En) => "Power plan",
            (Self::PowerMode, Locale::PtBr) => "Plano de energia",
            (Self::AcSleepMinutes, Locale::Es) => "Suspensión conectado a corriente (AC)",
            (Self::AcSleepMinutes, Locale::En) => "Sleep timeout on AC power",
            (Self::AcSleepMinutes, Locale::PtBr) => "Suspensão na tomada (AC)",
            (Self::DnsServers, Locale::Es) => "Servidores DNS primarios",
            (Self::DnsServers, Locale::En) => "Primary DNS servers",
            (Self::DnsServers, Locale::PtBr) => "Servidores DNS primários",
            (Self::NetworkPowerSaving, Locale::Es) => "Ahorro de energía en placa de red",
            (Self::NetworkPowerSaving, Locale::En) => "Network adapter power saving",
            (Self::NetworkPowerSaving, Locale::PtBr) => "Economia de energia na placa de rede",
            (Self::NetworkLowLatency, Locale::Es) => "Baja latencia TCP / Red",
            (Self::NetworkLowLatency, Locale::En) => "Low-latency TCP / Network",
            (Self::NetworkLowLatency, Locale::PtBr) => "Baixa latência TCP / Rede",
            (Self::GameMode, Locale::Es) => "Modo de rendimiento interactivo / Game Mode",
            (Self::GameMode, Locale::En) => "Interactive performance / Game Mode",
            (Self::GameMode, Locale::PtBr) => "Modo de desempenho interativo / Game Mode",
            (Self::ForegroundPriority, Locale::Es) => "Prioridad de aplicaciones en primer plano",
            (Self::ForegroundPriority, Locale::En) => "Foreground application priority",
            (Self::ForegroundPriority, Locale::PtBr) => {
                "Prioridade de aplicativos em primeiro plano"
            }
            (Self::UsbSelectiveSuspend, Locale::Es) => "Suspensión selectiva de puertos USB (AC)",
            (Self::UsbSelectiveSuspend, Locale::En) => "USB selective suspend (AC)",
            (Self::UsbSelectiveSuspend, Locale::PtBr) => "Suspensão seletiva de portas USB (AC)",
            (Self::GpuHardwareScheduling, Locale::Es) => {
                "Programación de GPU acelerada por hardware (HAGS)"
            }
            (Self::GpuHardwareScheduling, Locale::En) => {
                "Hardware-Accelerated GPU Scheduling (HAGS)"
            }
            (Self::GpuHardwareScheduling, Locale::PtBr) => {
                "Agendamento de GPU acelerado por hardware (HAGS)"
            }
            (Self::MouseAcceleration, Locale::Es) => {
                "Aceleración del mouse (Enhance Pointer Precision)"
            }
            (Self::MouseAcceleration, Locale::En) => {
                "Mouse acceleration (Enhance Pointer Precision)"
            }
            (Self::MouseAcceleration, Locale::PtBr) => {
                "Aceleração do mouse (Aprimorar precisão do ponteiro)"
            }
            (Self::DeliveryOptimization, Locale::Es) => {
                "Windows Update P2P (Delivery Optimization)"
            }
            (Self::DeliveryOptimization, Locale::En) => {
                "Windows Update P2P (Delivery Optimization)"
            }
            (Self::DeliveryOptimization, Locale::PtBr) => {
                "Windows Update P2P (Otimização de Entrega)"
            }
            (Self::BackgroundApps, Locale::Es) => "Apps en segundo plano (Microsoft Store/UWP)",
            (Self::BackgroundApps, Locale::En) => "Background apps (Microsoft Store/UWP)",
            (Self::BackgroundApps, Locale::PtBr) => "Apps em segundo plano (Microsoft Store/UWP)",
            (Self::WindowsTelemetry, Locale::Es) => "Telemetría de diagnóstico de Windows",
            (Self::WindowsTelemetry, Locale::En) => "Windows diagnostic telemetry",
            (Self::WindowsTelemetry, Locale::PtBr) => "Telemetria de diagnóstico do Windows",
            (Self::Hibernation, Locale::Es) => "Hibernación en PC de escritorio (hiberfil.sys)",
            (Self::Hibernation, Locale::En) => "Desktop hibernation (hiberfil.sys)",
            (Self::Hibernation, Locale::PtBr) => "Hibernação em desktop (hiberfil.sys)",
            (Self::LongPathsEnabled, Locale::Es) => "Rutas largas de archivos (>260 caracteres)",
            (Self::LongPathsEnabled, Locale::En) => "Long file paths (>260 characters)",
            (Self::LongPathsEnabled, Locale::PtBr) => {
                "Caminhos longos de arquivos (>260 caracteres)"
            }
            (Self::EndTaskOnTaskbar, Locale::Es) => "Finalizar tarea con clic derecho en barra",
            (Self::EndTaskOnTaskbar, Locale::En) => "End Task on taskbar right-click",
            (Self::EndTaskOnTaskbar, Locale::PtBr) => {
                "Finalizar tarefa no menu da barra de tarefas"
            }
            (Self::BingStartSearch, Locale::Es) => "Búsqueda web de Bing en Menú Inicio",
            (Self::BingStartSearch, Locale::En) => "Bing web search in Start Menu",
            (Self::BingStartSearch, Locale::PtBr) => "Busca web do Bing no Menu Iniciar",
            (Self::MultiplaneOverlay, Locale::Es) => "Multiplane Overlay de GPU (DWM MPO)",
            (Self::MultiplaneOverlay, Locale::En) => "GPU Multiplane Overlay (DWM MPO)",
            (Self::MultiplaneOverlay, Locale::PtBr) => "Multiplane Overlay da GPU (DWM MPO)",
        }
    }

    /// Human-readable title in Spanish for the UI.
    pub fn title(self) -> &'static str {
        self.title_for(Locale::Es)
    }
}

fn default_na() -> String {
    "n/a".to_string()
}

/// Snapshot of the current OS tunable settings read from the host machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemSettingsState {
    pub platform: PlatformKind,
    /// Primary active network interface/service name (e.g. "Wi-Fi", "Ethernet").
    pub primary_network_service: String,
    /// Current power mode identifier (`low_power`, `balanced`, `high_performance`).
    pub power_mode: String,
    /// Current AC display sleep timeout in minutes (`0` means disabled/never).
    pub ac_sleep_minutes: u32,
    /// Current DNS servers (e.g. `"system"` or `"1.1.1.1, 8.8.8.8"`).
    pub dns_servers: String,
    /// Whether network power saving is enabled (`enabled` / `disabled`).
    pub network_power_saving: String,
    /// Whether low-latency TCP tuning is active (`default` / `optimized`).
    pub network_low_latency: String,
    /// Whether OS game/performance mode is enabled (`enabled` / `disabled`).
    pub game_mode: String,
    /// Foreground scheduling bias (`balanced` / `foreground`).
    pub foreground_priority: String,
    /// USB selective suspend on AC (`enabled` / `disabled` / `n/a`).
    #[serde(default = "default_na")]
    pub usb_selective_suspend: String,
    /// Hardware-Accelerated GPU Scheduling (`enabled` / `disabled` / `n/a`).
    #[serde(default = "default_na")]
    pub gpu_hardware_scheduling: String,
    /// Mouse acceleration (`enabled` / `disabled` / `n/a`).
    #[serde(default = "default_na")]
    pub mouse_acceleration: String,
    /// Windows Update Delivery Optimization P2P (`enabled` / `disabled` / `n/a`).
    #[serde(default = "default_na")]
    pub delivery_optimization: String,
    /// Store/UWP background apps (`enabled` / `disabled` / `n/a`).
    #[serde(default = "default_na")]
    pub background_apps: String,
    /// Windows Telemetry (`enabled` / `disabled` / `n/a`).
    #[serde(default = "default_na")]
    pub windows_telemetry: String,
    /// Windows Desktop Hibernation (`enabled` / `disabled` / `n/a` on laptops/macOS).
    #[serde(default = "default_na")]
    pub hibernation: String,
    /// Win32 Long Paths >260 chars (`enabled` / `disabled` / `n/a`).
    #[serde(default = "default_na")]
    pub long_paths_enabled: String,
    /// Windows 11 End Task on taskbar right-click (`enabled` / `disabled` / `n/a`).
    #[serde(default = "default_na")]
    pub end_task_on_taskbar: String,
    /// Bing web search in Start menu (`enabled` / `disabled` / `n/a`).
    #[serde(default = "default_na")]
    pub bing_start_search: String,
    /// DWM Multiplane Overlay (`enabled` / `disabled` / `n/a`).
    #[serde(default = "default_na")]
    pub multiplane_overlay: String,
}

impl SystemSettingsState {
    /// Reads the current value of a specific [`SettingKey`] as a normalized string.
    pub fn value_of(&self, key: SettingKey) -> String {
        match key {
            SettingKey::PowerMode => self.power_mode.clone(),
            SettingKey::AcSleepMinutes => self.ac_sleep_minutes.to_string(),
            SettingKey::DnsServers => self.dns_servers.clone(),
            SettingKey::NetworkPowerSaving => self.network_power_saving.clone(),
            SettingKey::NetworkLowLatency => self.network_low_latency.clone(),
            SettingKey::GameMode => self.game_mode.clone(),
            SettingKey::ForegroundPriority => self.foreground_priority.clone(),
            SettingKey::UsbSelectiveSuspend => self.usb_selective_suspend.clone(),
            SettingKey::GpuHardwareScheduling => self.gpu_hardware_scheduling.clone(),
            SettingKey::MouseAcceleration => self.mouse_acceleration.clone(),
            SettingKey::DeliveryOptimization => self.delivery_optimization.clone(),
            SettingKey::BackgroundApps => self.background_apps.clone(),
            SettingKey::WindowsTelemetry => self.windows_telemetry.clone(),
            SettingKey::Hibernation => self.hibernation.clone(),
            SettingKey::LongPathsEnabled => self.long_paths_enabled.clone(),
            SettingKey::EndTaskOnTaskbar => self.end_task_on_taskbar.clone(),
            SettingKey::BingStartSearch => self.bing_start_search.clone(),
            SettingKey::MultiplaneOverlay => self.multiplane_overlay.clone(),
        }
    }

    /// Produces a [`SettingChange`] representing a rollback to this snapshot's value.
    pub fn change_to_restore(&self, key: SettingKey, current_value: String) -> SettingChange {
        SettingChange {
            key,
            previous_value: current_value,
            target_value: self.value_of(key),
            network_service: self.primary_network_service.clone(),
        }
    }
}

/// A single desired mutation to an OS setting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingChange {
    pub key: SettingKey,
    pub previous_value: String,
    pub target_value: String,
    pub network_service: String,
}

/// A single auditable OS command generated for a [`SettingChange`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedCommand {
    pub key: SettingKey,
    pub description: String,
    pub command_preview: String,
    pub requires_elevation: bool,
}

/// Full execution plan presented to the user before running any OS mutation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionPlan {
    pub commands: Vec<PlannedCommand>,
    pub requires_elevation: bool,
}

/// Result of executing an [`ExecutionPlan`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionReport {
    pub applied_count: usize,
    pub stdout: String,
    pub stderr: String,
    pub succeeded: bool,
}

/// Extra hardware metadata not always exposed uniformly by `sysinfo`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareExtras {
    pub gpu_summary: String,
    pub battery_summary: String,
    pub disk_health_summary: String,
    pub ram_details: String,
    pub link_speed_summary: String,
}

/// Narrow, deep interface encapsulating all OS-specific inspection and mutation.
pub trait SystemAdapter: Send + Sync {
    /// Returns the OS family handled by this adapter.
    fn platform(&self) -> PlatformKind;

    /// Reads the host's current tunable configuration state.
    fn read_system_state(&self) -> Result<SystemSettingsState>;

    /// Reads supplementary hardware details (GPU, battery health, SMART status).
    fn read_hardware_extras(&self) -> HardwareExtras;

    /// Translates desired setting changes into explicit, user-auditable commands.
    fn build_apply_plan(&self, changes: &[SettingChange]) -> ExecutionPlan;

    /// Executes a previously built plan, prompting for elevation only if required.
    fn execute_plan(&self, plan: &ExecutionPlan) -> Result<ExecutionReport>;
}

/// Opens a directory in the native OS file manager, or reveals a specific file
/// inside its parent folder (Finder on macOS, Explorer on Windows).
pub fn open_in_file_manager(path: &std::path::Path) -> Result<()> {
    let is_file = path.is_file();

    #[cfg(target_os = "macos")]
    {
        let mut cmd = std::process::Command::new("open");
        if is_file {
            cmd.arg("-R");
        }
        cmd.arg(path)
            .spawn()
            .map_err(|e| anyhow::anyhow!("No se pudo abrir Finder para {}: {e}", path.display()))?;
        Ok(())
    }

    #[cfg(target_os = "windows")]
    {
        // Intentionally avoid CREATE_NO_WINDOW since explorer.exe is a GUI application.
        let mut cmd = std::process::Command::new("explorer");
        if is_file {
            let mut arg = std::ffi::OsString::from("/select,");
            arg.push(path.as_os_str());
            cmd.arg(arg);
        } else {
            cmd.arg(path);
        }
        cmd.spawn().map_err(|e| {
            anyhow::anyhow!("No se pudo abrir Explorer para {}: {e}", path.display())
        })?;
        Ok(())
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (path, is_file);
        anyhow::bail!("Apertura en gestor de archivos no soportada en este sistema operativo.")
    }
}

/// Returns the native [`SystemAdapter`] for the current operating system.
pub fn native_adapter() -> Box<dyn SystemAdapter> {
    #[cfg(target_os = "macos")]
    {
        Box::new(macos::MacOsAdapter)
    }
    #[cfg(target_os = "windows")]
    {
        Box::new(windows::WindowsAdapter)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Box::new(UnsupportedAdapter)
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
struct UnsupportedAdapter;

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
impl SystemAdapter for UnsupportedAdapter {
    fn platform(&self) -> PlatformKind {
        PlatformKind::Unsupported
    }

    fn read_system_state(&self) -> Result<SystemSettingsState> {
        anyhow::bail!("HardwareForge solo soporta macOS y Windows.")
    }

    fn read_hardware_extras(&self) -> HardwareExtras {
        HardwareExtras::default()
    }

    fn build_apply_plan(&self, _changes: &[SettingChange]) -> ExecutionPlan {
        ExecutionPlan {
            commands: Vec::new(),
            requires_elevation: false,
        }
    }

    fn execute_plan(&self, _plan: &ExecutionPlan) -> Result<ExecutionReport> {
        anyhow::bail!("HardwareForge solo soporta macOS y Windows.")
    }
}

/// Deterministic in-memory adapter used by unit and integration tests.
#[cfg(test)]
pub mod fake {
    use super::*;
    use std::sync::Mutex;

    /// Fake [`SystemAdapter`] that records executed plans and mutates in-memory state.
    pub struct FakeSystemAdapter {
        pub state: Mutex<SystemSettingsState>,
        pub executed_plans: Mutex<Vec<ExecutionPlan>>,
    }

    impl FakeSystemAdapter {
        pub fn new(initial: SystemSettingsState) -> Self {
            Self {
                state: Mutex::new(initial),
                executed_plans: Mutex::new(Vec::new()),
            }
        }
    }

    impl SystemAdapter for FakeSystemAdapter {
        fn platform(&self) -> PlatformKind {
            self.state.lock().expect("lock").platform
        }

        fn read_system_state(&self) -> Result<SystemSettingsState> {
            Ok(self.state.lock().expect("lock").clone())
        }

        fn read_hardware_extras(&self) -> HardwareExtras {
            HardwareExtras {
                gpu_summary: "Apple M3 Pro (Simulated)".into(),
                battery_summary: "Normal · 96% salud · 42 ciclos".into(),
                disk_health_summary: "SMART Verificado".into(),
                ram_details: "LPDDR5 Unified".into(),
                link_speed_summary: "en0 · 1000 Mbps".into(),
            }
        }

        fn build_apply_plan(&self, changes: &[SettingChange]) -> ExecutionPlan {
            let commands: Vec<PlannedCommand> = changes
                .iter()
                .map(|c| PlannedCommand {
                    key: c.key,
                    description: format!("Set {:?} -> {}", c.key, c.target_value),
                    command_preview: format!("fake-apply {:?} {}", c.key, c.target_value),
                    requires_elevation: true,
                })
                .collect();
            let requires_elevation = commands.iter().any(|c| c.requires_elevation);
            ExecutionPlan {
                commands,
                requires_elevation,
            }
        }

        fn execute_plan(&self, plan: &ExecutionPlan) -> Result<ExecutionReport> {
            let mut state = self.state.lock().expect("lock");
            for cmd in &plan.commands {
                // Parse the synthetic "fake-apply <Key> <value>" command back into state.
                if let Some(value) = cmd.command_preview.split_whitespace().nth(2) {
                    match cmd.key {
                        SettingKey::PowerMode => state.power_mode = value.to_string(),
                        SettingKey::AcSleepMinutes => {
                            state.ac_sleep_minutes = value.parse().unwrap_or(state.ac_sleep_minutes)
                        }
                        SettingKey::DnsServers => {
                            state.dns_servers = cmd
                                .command_preview
                                .splitn(3, ' ')
                                .nth(2)
                                .unwrap_or(value)
                                .to_string()
                        }
                        SettingKey::NetworkPowerSaving => {
                            state.network_power_saving = value.to_string()
                        }
                        SettingKey::NetworkLowLatency => {
                            state.network_low_latency = value.to_string()
                        }
                        SettingKey::GameMode => state.game_mode = value.to_string(),
                        SettingKey::ForegroundPriority => {
                            state.foreground_priority = value.to_string()
                        }
                        SettingKey::UsbSelectiveSuspend => {
                            state.usb_selective_suspend = value.to_string()
                        }
                        SettingKey::GpuHardwareScheduling => {
                            state.gpu_hardware_scheduling = value.to_string()
                        }
                        SettingKey::MouseAcceleration => {
                            state.mouse_acceleration = value.to_string()
                        }
                        SettingKey::DeliveryOptimization => {
                            state.delivery_optimization = value.to_string()
                        }
                        SettingKey::BackgroundApps => state.background_apps = value.to_string(),
                        SettingKey::WindowsTelemetry => state.windows_telemetry = value.to_string(),
                        SettingKey::Hibernation => state.hibernation = value.to_string(),
                        SettingKey::LongPathsEnabled => {
                            state.long_paths_enabled = value.to_string()
                        }
                        SettingKey::EndTaskOnTaskbar => {
                            state.end_task_on_taskbar = value.to_string()
                        }
                        SettingKey::BingStartSearch => state.bing_start_search = value.to_string(),
                        SettingKey::MultiplaneOverlay => {
                            state.multiplane_overlay = value.to_string()
                        }
                    }
                }
            }
            self.executed_plans.lock().expect("lock").push(plan.clone());
            Ok(ExecutionReport {
                applied_count: plan.commands.len(),
                stdout: "ok".into(),
                stderr: String::new(),
                succeeded: true,
            })
        }
    }
}
