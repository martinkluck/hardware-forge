//! Performance profiles and recommendation diff engine.
//!
//! Translates the user's workload goal (**Oficina Liviano**, **Oficina Pesado**,
//! **Desarrollador**, or **Gamer**) into concrete, auditable OS setting targets
//! and compares them against the live [`SystemSettingsState`].

use crate::i18n::Locale;
use crate::platform::{SettingChange, SettingKey, SystemSettingsState, parse_valid_dns_ips};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

/// Target usage profile supported by HardwareForge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProfileKind {
    /// Word, browser with light tabs, email, video calls — prioritizes silence and battery.
    LightOffice,
    /// Large Excel workbooks, macros, heavy Word documents, multitasking — sustained responsiveness.
    HeavyOffice,
    /// IDEs, builds, Docker, local DBs, SSH — sustained power without throttling background services.
    Developer,
    /// Gaming — lowest latency, zero power-saving throttling, optimized network & foreground priority.
    Gamer,
    /// User-defined editable profile that can be exported/imported as JSON.
    Custom,
}

fn default_disabled() -> String {
    "disabled".into()
}
fn default_enabled() -> String {
    "enabled".into()
}

/// Editable target values backing [`ProfileKind::Custom`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomProfileSettings {
    pub power_mode: String,
    pub ac_sleep_minutes: u32,
    pub dns_servers: String,
    pub network_power_saving: String,
    pub network_low_latency: String,
    pub game_mode: String,
    pub foreground_priority: String,
    #[serde(default = "default_disabled")]
    pub usb_selective_suspend: String,
    #[serde(default = "default_enabled")]
    pub gpu_hardware_scheduling: String,
    #[serde(default = "default_disabled")]
    pub mouse_acceleration: String,
    #[serde(default = "default_disabled")]
    pub delivery_optimization: String,
    #[serde(default = "default_disabled")]
    pub background_apps: String,
    #[serde(default = "default_disabled")]
    pub windows_telemetry: String,
    #[serde(default = "default_disabled")]
    pub hibernation: String,
    #[serde(default = "default_enabled")]
    pub long_paths_enabled: String,
    #[serde(default = "default_enabled")]
    pub end_task_on_taskbar: String,
    #[serde(default = "default_disabled")]
    pub bing_start_search: String,
    #[serde(default = "default_enabled")]
    pub multiplane_overlay: String,
}

impl Default for CustomProfileSettings {
    fn default() -> Self {
        Self {
            power_mode: "high_performance".into(),
            ac_sleep_minutes: 30,
            dns_servers: "1.1.1.1, 1.0.0.1".into(),
            network_power_saving: "disabled".into(),
            network_low_latency: "optimized".into(),
            game_mode: "disabled".into(),
            foreground_priority: "balanced".into(),
            usb_selective_suspend: "disabled".into(),
            gpu_hardware_scheduling: "enabled".into(),
            mouse_acceleration: "disabled".into(),
            delivery_optimization: "disabled".into(),
            background_apps: "disabled".into(),
            windows_telemetry: "disabled".into(),
            hibernation: "disabled".into(),
            long_paths_enabled: "enabled".into(),
            end_task_on_taskbar: "enabled".into(),
            bing_start_search: "disabled".into(),
            multiplane_overlay: "enabled".into(),
        }
    }
}

fn toggle_enabled(v: &mut String) {
    *v = if v == "enabled" {
        "disabled".into()
    } else {
        "enabled".into()
    };
}

impl CustomProfileSettings {
    /// Validates every field of a custom profile (critical when importing untrusted JSON).
    pub fn validate(&self) -> Result<()> {
        const ALLOWED_POWER: [&str; 3] = ["low_power", "balanced", "high_performance"];
        const ALLOWED_TOGGLE: [&str; 2] = ["enabled", "disabled"];
        const ALLOWED_LATENCY: [&str; 2] = ["default", "optimized"];
        const ALLOWED_PRIO: [&str; 2] = ["balanced", "foreground"];

        if !ALLOWED_POWER.contains(&self.power_mode.as_str()) {
            bail!("power_mode inválido: '{}'", self.power_mode);
        }
        if self.ac_sleep_minutes > 1440 {
            bail!(
                "ac_sleep_minutes fuera de rango (0..=1440): {}",
                self.ac_sleep_minutes
            );
        }
        parse_valid_dns_ips(&self.dns_servers)?;
        if !ALLOWED_LATENCY.contains(&self.network_low_latency.as_str()) {
            bail!(
                "network_low_latency inválido: '{}'",
                self.network_low_latency
            );
        }
        if !ALLOWED_PRIO.contains(&self.foreground_priority.as_str()) {
            bail!(
                "foreground_priority inválido: '{}'",
                self.foreground_priority
            );
        }
        for (name, val) in [
            ("network_power_saving", &self.network_power_saving),
            ("game_mode", &self.game_mode),
            ("usb_selective_suspend", &self.usb_selective_suspend),
            ("gpu_hardware_scheduling", &self.gpu_hardware_scheduling),
            ("mouse_acceleration", &self.mouse_acceleration),
            ("delivery_optimization", &self.delivery_optimization),
            ("background_apps", &self.background_apps),
            ("windows_telemetry", &self.windows_telemetry),
            ("hibernation", &self.hibernation),
            ("long_paths_enabled", &self.long_paths_enabled),
            ("end_task_on_taskbar", &self.end_task_on_taskbar),
            ("bing_start_search", &self.bing_start_search),
            ("multiplane_overlay", &self.multiplane_overlay),
        ] {
            if !ALLOWED_TOGGLE.contains(&val.as_str()) {
                bail!("{name} inválido: '{val}'");
            }
        }
        Ok(())
    }

    /// Cycles a setting through sensible presets when clicked in the Custom editor.
    pub fn cycle_setting(&mut self, key: SettingKey) {
        match key {
            SettingKey::PowerMode => {
                self.power_mode = match self.power_mode.as_str() {
                    "low_power" => "balanced",
                    "balanced" => "high_performance",
                    _ => "low_power",
                }
                .into();
            }
            SettingKey::AcSleepMinutes => {
                self.ac_sleep_minutes = match self.ac_sleep_minutes {
                    0 => 15,
                    15 => 30,
                    30 => 60,
                    _ => 0,
                };
            }
            SettingKey::DnsServers => {
                self.dns_servers = match self.dns_servers.as_str() {
                    "system" => "1.1.1.1, 1.0.0.1",
                    "1.1.1.1, 1.0.0.1" => "8.8.8.8, 8.8.4.4",
                    "8.8.8.8, 8.8.4.4" => "9.9.9.9, 149.112.112.112",
                    "9.9.9.9, 149.112.112.112" => "94.140.14.14, 94.140.15.15",
                    _ => "system",
                }
                .into();
            }
            SettingKey::NetworkLowLatency => {
                self.network_low_latency = if self.network_low_latency == "optimized" {
                    "default".into()
                } else {
                    "optimized".into()
                };
            }
            SettingKey::ForegroundPriority => {
                self.foreground_priority = if self.foreground_priority == "foreground" {
                    "balanced".into()
                } else {
                    "foreground".into()
                };
            }
            SettingKey::NetworkPowerSaving => toggle_enabled(&mut self.network_power_saving),
            SettingKey::GameMode => toggle_enabled(&mut self.game_mode),
            SettingKey::UsbSelectiveSuspend => toggle_enabled(&mut self.usb_selective_suspend),
            SettingKey::GpuHardwareScheduling => toggle_enabled(&mut self.gpu_hardware_scheduling),
            SettingKey::MouseAcceleration => toggle_enabled(&mut self.mouse_acceleration),
            SettingKey::DeliveryOptimization => toggle_enabled(&mut self.delivery_optimization),
            SettingKey::BackgroundApps => toggle_enabled(&mut self.background_apps),
            SettingKey::WindowsTelemetry => toggle_enabled(&mut self.windows_telemetry),
            SettingKey::Hibernation => toggle_enabled(&mut self.hibernation),
            SettingKey::LongPathsEnabled => toggle_enabled(&mut self.long_paths_enabled),
            SettingKey::EndTaskOnTaskbar => toggle_enabled(&mut self.end_task_on_taskbar),
            SettingKey::BingStartSearch => toggle_enabled(&mut self.bing_start_search),
            SettingKey::MultiplaneOverlay => toggle_enabled(&mut self.multiplane_overlay),
        }
    }
}

impl ProfileKind {
    /// Built-in preset profiles in 2x2 display order.
    pub const ALL: [ProfileKind; 5] = [
        Self::LightOffice,
        Self::HeavyOffice,
        Self::Developer,
        Self::Gamer,
        Self::Custom,
    ];

    /// Display name localized for `locale`.
    pub fn title_for(self, locale: Locale) -> &'static str {
        match (self, locale) {
            (Self::LightOffice, Locale::Es) => "Oficina Liviano",
            (Self::LightOffice, Locale::En) => "Light Office",
            (Self::LightOffice, Locale::PtBr) => "Escritório Leve",
            (Self::HeavyOffice, Locale::Es) => "Oficina Pesado",
            (Self::HeavyOffice, Locale::En) => "Heavy Office",
            (Self::HeavyOffice, Locale::PtBr) => "Escritório Pesado",
            (Self::Developer, Locale::Es) => "Desarrollador",
            (Self::Developer, Locale::En) => "Developer",
            (Self::Developer, Locale::PtBr) => "Desenvolvedor",
            (Self::Gamer, Locale::Es | Locale::En | Locale::PtBr) => "Gamer",
            (Self::Custom, Locale::Es) => "Personalizado",
            (Self::Custom, Locale::En) => "Custom",
            (Self::Custom, Locale::PtBr) => "Personalizado",
        }
    }

    /// Display name in Spanish.
    pub fn title(self) -> &'static str {
        self.title_for(Locale::Es)
    }

    /// Short workload summary localized for `locale`.
    pub fn description_for(self, locale: Locale) -> &'static str {
        match (self, locale) {
            (Self::LightOffice, Locale::Es) => {
                "Word, navegador y reuniones. Prioriza silencio térmico, eficiencia y batería."
            }
            (Self::LightOffice, Locale::En) => {
                "Docs, browsing, and video calls. Prioritizes quiet thermals, efficiency, and battery."
            }
            (Self::LightOffice, Locale::PtBr) => {
                "Documentos, navegador e reuniões. Prioriza silêncio térmico, eficiência e bateria."
            }
            (Self::HeavyOffice, Locale::Es) => {
                "Excel pesados, macros y multitarea exigente. Prioriza respuesta sostenida al frente."
            }
            (Self::HeavyOffice, Locale::En) => {
                "Large spreadsheets, macros, and heavy multitasking. Prioritizes sustained foreground responsiveness."
            }
            (Self::HeavyOffice, Locale::PtBr) => {
                "Planilhas pesadas, macros e multitarefa intensa. Prioriza resposta sustentada em primeiro plano."
            }
            (Self::Developer, Locale::Es) => {
                "IDEs, compilaciones, Docker y SSH. Alto rendimiento sin estrangular procesos en segundo plano."
            }
            (Self::Developer, Locale::En) => {
                "IDEs, builds, Docker, and SSH. Sustained performance without throttling background workloads."
            }
            (Self::Developer, Locale::PtBr) => {
                "IDEs, compilações, Docker e SSH. Alto desempenho sem limitar processos em segundo plano."
            }
            (Self::Gamer, Locale::Es) => {
                "Máximo rendimiento, baja latencia de red (DNS + TCP) y prioridad total a la ventana activa."
            }
            (Self::Gamer, Locale::En) => {
                "Peak performance, low network latency (DNS + TCP), and full priority for the active window."
            }
            (Self::Gamer, Locale::PtBr) => {
                "Desempenho máximo, baixa latência de rede (DNS + TCP) e prioridade total para a janela ativa."
            }
            (Self::Custom, Locale::Es) => {
                "Configuración editable a medida, exportable e importable en JSON entre equipos."
            }
            (Self::Custom, Locale::En) => {
                "Editable custom configuration, exportable and importable as JSON across machines."
            }
            (Self::Custom, Locale::PtBr) => {
                "Configuração editável sob medida, exportável e importável em JSON entre máquinas."
            }
        }
    }

    /// Short workload summary explaining when to choose this profile.
    pub fn description(self) -> &'static str {
        self.description_for(Locale::Es)
    }

    /// Slug used in snapshot filenames and config files.
    pub fn slug(self) -> &'static str {
        match self {
            Self::LightOffice => "oficina-liviano",
            Self::HeavyOffice => "oficina-pesado",
            Self::Developer => "desarrollador",
            Self::Gamer => "gamer",
            Self::Custom => "personalizado",
        }
    }
}

/// Expected impact of applying a recommendation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImpactLevel {
    High,
    Medium,
    Low,
}

impl ImpactLevel {
    pub fn label_for(self, locale: Locale) -> &'static str {
        match (self, locale) {
            (Self::High, Locale::Es) => "Impacto Alto",
            (Self::High, Locale::En) => "High Impact",
            (Self::High, Locale::PtBr) => "Impacto Alto",
            (Self::Medium, Locale::Es) => "Impacto Medio",
            (Self::Medium, Locale::En) => "Medium Impact",
            (Self::Medium, Locale::PtBr) => "Impacto Médio",
            (Self::Low, Locale::Es) => "Impacto Bajo",
            (Self::Low, Locale::En) => "Low Impact",
            (Self::Low, Locale::PtBr) => "Impacto Baixo",
        }
    }

    pub fn label(self) -> &'static str {
        self.label_for(Locale::Es)
    }
}

/// Concrete recommendation produced by comparing a profile against live OS state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recommendation {
    pub key: SettingKey,
    pub category: String,
    pub title: String,
    pub current_value: String,
    pub recommended_value: String,
    pub impact: ImpactLevel,
    pub rationale: String,
    pub already_optimal: bool,
}

impl Recommendation {
    /// Converts this recommendation into an executable [`SettingChange`].
    pub fn to_change(&self, network_service: &str) -> SettingChange {
        SettingChange {
            key: self.key,
            previous_value: self.current_value.clone(),
            target_value: self.recommended_value.clone(),
            network_service: network_service.to_string(),
        }
    }
}

/// Evaluates all managed OS settings for `profile` against `current` host state
/// using default values if `profile == ProfileKind::Custom`.
pub fn evaluate_profile(
    profile: ProfileKind,
    current: &SystemSettingsState,
) -> Vec<Recommendation> {
    evaluate_profile_with_custom(profile, &CustomProfileSettings::default(), current)
}

/// Evaluates all managed OS settings for `profile` (including custom overrides).
pub fn evaluate_profile_with_custom(
    profile: ProfileKind,
    custom: &CustomProfileSettings,
    current: &SystemSettingsState,
) -> Vec<Recommendation> {
    let sleep_str = custom.ac_sleep_minutes.to_string();
    let specs: [(SettingKey, &str, ImpactLevel, &str); 18] = match profile {
        ProfileKind::Custom => [
            (
                SettingKey::PowerMode,
                &custom.power_mode,
                ImpactLevel::High,
                "Valor personalizado de plan de energía (clic en Editar para ciclar).",
            ),
            (
                SettingKey::AcSleepMinutes,
                &sleep_str,
                ImpactLevel::Low,
                "Minutos antes de suspender conectado a corriente (0 = nunca).",
            ),
            (
                SettingKey::DnsServers,
                &custom.dns_servers,
                ImpactLevel::Medium,
                "Servidores DNS personalizados (o elegidos desde el Benchmark de DNS).",
            ),
            (
                SettingKey::NetworkPowerSaving,
                &custom.network_power_saving,
                ImpactLevel::Medium,
                "Política personalizada de ahorro energético en placa de red.",
            ),
            (
                SettingKey::NetworkLowLatency,
                &custom.network_low_latency,
                ImpactLevel::Medium,
                "Ajuste personalizado de baja latencia TCP / interrupciones.",
            ),
            (
                SettingKey::GameMode,
                &custom.game_mode,
                ImpactLevel::Medium,
                "Control personalizado de Game Mode / App Nap.",
            ),
            (
                SettingKey::ForegroundPriority,
                &custom.foreground_priority,
                ImpactLevel::High,
                "Prioridad personalizada de aplicaciones en primer plano.",
            ),
            (
                SettingKey::UsbSelectiveSuspend,
                &custom.usb_selective_suspend,
                ImpactLevel::Medium,
                "Control de suspensión selectiva de puertos USB en corriente (AC).",
            ),
            (
                SettingKey::GpuHardwareScheduling,
                &custom.gpu_hardware_scheduling,
                ImpactLevel::Medium,
                "Programación de GPU acelerada por hardware (HAGS en Windows).",
            ),
            (
                SettingKey::MouseAcceleration,
                &custom.mouse_acceleration,
                ImpactLevel::Medium,
                "Control de aceleración de puntero (Enhance Pointer Precision).",
            ),
            (
                SettingKey::DeliveryOptimization,
                &custom.delivery_optimization,
                ImpactLevel::Medium,
                "Subida P2P de actualizaciones de Windows Update (Delivery Optimization).",
            ),
            (
                SettingKey::BackgroundApps,
                &custom.background_apps,
                ImpactLevel::Medium,
                "Permiso de ejecución en segundo plano para apps Microsoft Store/UWP.",
            ),
            (
                SettingKey::WindowsTelemetry,
                &custom.windows_telemetry,
                ImpactLevel::Medium,
                "Nivel de telemetría de diagnóstico de Windows (AllowTelemetry + DiagTrack).",
            ),
            (
                SettingKey::Hibernation,
                &custom.hibernation,
                ImpactLevel::Low,
                "Hibernación en PC de escritorio (libera hiberfil.sys y reduce escrituras SSD).",
            ),
            (
                SettingKey::LongPathsEnabled,
                &custom.long_paths_enabled,
                ImpactLevel::Low,
                "Soporte Win32 para rutas >260 caracteres (Git, Node, Cargo).",
            ),
            (
                SettingKey::EndTaskOnTaskbar,
                &custom.end_task_on_taskbar,
                ImpactLevel::Low,
                "Opción 'Finalizar tarea' en clic derecho de la barra de tareas (Win11).",
            ),
            (
                SettingKey::BingStartSearch,
                &custom.bing_start_search,
                ImpactLevel::Low,
                "Resultados web de Bing en la búsqueda del Menú Inicio.",
            ),
            (
                SettingKey::MultiplaneOverlay,
                &custom.multiplane_overlay,
                ImpactLevel::Low,
                "DWM Multiplane Overlay (desactivar solo si tenés flicker/stutter en GPU).",
            ),
        ],
        ProfileKind::LightOffice => [
            (
                SettingKey::PowerMode,
                "balanced",
                ImpactLevel::High,
                "Mantiene eficiencia energética y ventiladores silenciosos sin sacrificar fluidez.",
            ),
            (
                SettingKey::AcSleepMinutes,
                "15",
                ImpactLevel::Low,
                "Suspende pantalla tras 15 min de inactividad en AC para ahorrar energía.",
            ),
            (
                SettingKey::DnsServers,
                "1.1.1.1, 8.8.8.8",
                ImpactLevel::Medium,
                "Acelera apertura de páginas web y servicios en la nube frente al DNS del ISP.",
            ),
            (
                SettingKey::NetworkPowerSaving,
                "enabled",
                ImpactLevel::Low,
                "Conserva el ahorro de energía de la placa de red para tareas livianas.",
            ),
            (
                SettingKey::NetworkLowLatency,
                "default",
                ImpactLevel::Low,
                "Mantiene los parámetros TCP estándar del sistema operativo.",
            ),
            (
                SettingKey::GameMode,
                "disabled",
                ImpactLevel::Low,
                "Permite que el sistema suspenda apps en segundo plano para reducir consumo.",
            ),
            (
                SettingKey::ForegroundPriority,
                "balanced",
                ImpactLevel::Low,
                "Reparto equitativo de CPU entre apps activas y sincronización en segundo plano.",
            ),
            (
                SettingKey::UsbSelectiveSuspend,
                "enabled",
                ImpactLevel::Low,
                "Permite ahorrar energía en puertos USB inactivos durante tareas de oficina.",
            ),
            (
                SettingKey::GpuHardwareScheduling,
                "enabled",
                ImpactLevel::Low,
                "Descarga el scheduler gráfico a la GPU dedicada cuando está soportado.",
            ),
            (
                SettingKey::MouseAcceleration,
                "enabled",
                ImpactLevel::Low,
                "Conserva la curva estándar de puntero cómoda para touchpad y escritorio.",
            ),
            (
                SettingKey::DeliveryOptimization,
                "disabled",
                ImpactLevel::Medium,
                "Evita que Windows Update consuma subida de internet compartiendo updates P2P.",
            ),
            (
                SettingKey::BackgroundApps,
                "enabled",
                ImpactLevel::Low,
                "Permite sincronización habitual de correo, calendario y notificaciones.",
            ),
            (
                SettingKey::WindowsTelemetry,
                "disabled",
                ImpactLevel::Medium,
                "Reduce tráfico y procesos de telemetría en segundo plano de forma reversible.",
            ),
            (
                SettingKey::Hibernation,
                "enabled",
                ImpactLevel::Low,
                "Conserva hibernación disponible si usás suspensión profunda en oficina.",
            ),
            (
                SettingKey::LongPathsEnabled,
                "disabled",
                ImpactLevel::Low,
                "Mantiene el comportamiento Win32 estándar.",
            ),
            (
                SettingKey::EndTaskOnTaskbar,
                "disabled",
                ImpactLevel::Low,
                "Mantiene el menú contextual minimalista en la barra de tareas.",
            ),
            (
                SettingKey::BingStartSearch,
                "disabled",
                ImpactLevel::Low,
                "Hace instantánea la búsqueda de apps locales en el Menú Inicio sin lag web.",
            ),
            (
                SettingKey::MultiplaneOverlay,
                "enabled",
                ImpactLevel::Low,
                "Mantiene composición DWM acelerada por hardware (valor estándar de Windows).",
            ),
        ],
        ProfileKind::HeavyOffice => [
            (
                SettingKey::PowerMode,
                "high_performance",
                ImpactLevel::High,
                "Evita caídas de frecuencia en recálculos pesados de Excel, macros y documentos extensos.",
            ),
            (
                SettingKey::AcSleepMinutes,
                "30",
                ImpactLevel::Low,
                "Evita interrupciones de pantalla durante cargas largas o exportaciones en AC.",
            ),
            (
                SettingKey::DnsServers,
                "1.1.1.1, 8.8.8.8",
                ImpactLevel::Medium,
                "Reduce latencia al trabajar con planillas en la nube, SharePoint y correo.",
            ),
            (
                SettingKey::NetworkPowerSaving,
                "disabled",
                ImpactLevel::Medium,
                "Desactiva micro-cortes de ahorro energético en red durante transferencias sostenidas.",
            ),
            (
                SettingKey::NetworkLowLatency,
                "default",
                ImpactLevel::Low,
                "Prioriza throughput estable en descargas y sincronización de archivos grandes.",
            ),
            (
                SettingKey::GameMode,
                "enabled",
                ImpactLevel::Medium,
                "Reduce interferencia de tareas secundarias cuando una aplicación pesada está activa.",
            ),
            (
                SettingKey::ForegroundPriority,
                "foreground",
                ImpactLevel::High,
                "Asigna prioridad de planificación a la ventana activa (Excel/Word).",
            ),
            (
                SettingKey::UsbSelectiveSuspend,
                "disabled",
                ImpactLevel::Low,
                "Evita cortes en hubs USB, docks y periféricos durante sesiones pesadas.",
            ),
            (
                SettingKey::GpuHardwareScheduling,
                "enabled",
                ImpactLevel::Low,
                "Mantiene aceleración de interfaz y gráficos pesados gestionada por la GPU.",
            ),
            (
                SettingKey::MouseAcceleration,
                "enabled",
                ImpactLevel::Low,
                "Conserva la curva de puntero habitual de oficina.",
            ),
            (
                SettingKey::DeliveryOptimization,
                "disabled",
                ImpactLevel::Medium,
                "Evita saturación de subida P2P durante videollamadas y sincronización en la nube.",
            ),
            (
                SettingKey::BackgroundApps,
                "disabled",
                ImpactLevel::Medium,
                "Libera RAM y CPU impidiendo que apps UWP inactivas corran en segundo plano.",
            ),
            (
                SettingKey::WindowsTelemetry,
                "disabled",
                ImpactLevel::Medium,
                "Reduce overhead de CPU/disco de telemetría (DiagTrack) en segundo plano.",
            ),
            (
                SettingKey::Hibernation,
                "disabled",
                ImpactLevel::Low,
                "En PC de escritorio libera ~40% de RAM en C: (hiberfil.sys) y ahorra desgaste SSD.",
            ),
            (
                SettingKey::LongPathsEnabled,
                "disabled",
                ImpactLevel::Low,
                "Mantiene compatibilidad Win32 estándar.",
            ),
            (
                SettingKey::EndTaskOnTaskbar,
                "enabled",
                ImpactLevel::Low,
                "Permite cerrar apps colgadas directo desde clic derecho en la barra de tareas.",
            ),
            (
                SettingKey::BingStartSearch,
                "disabled",
                ImpactLevel::Low,
                "Acelera la búsqueda del Menú Inicio evitando consultas externas a Bing.",
            ),
            (
                SettingKey::MultiplaneOverlay,
                "enabled",
                ImpactLevel::Low,
                "Mantiene composición DWM acelerada por hardware (valor estándar de Windows).",
            ),
        ],
        ProfileKind::Developer => [
            (
                SettingKey::PowerMode,
                "high_performance",
                ImpactLevel::High,
                "Activa Alto/Máximo Rendimiento para sostener relojes en builds (Cargo/Node/Docker).",
            ),
            (
                SettingKey::AcSleepMinutes,
                "0",
                ImpactLevel::Medium,
                "Evita que el equipo se suspenda en corriente durante builds largos o contenedores.",
            ),
            (
                SettingKey::DnsServers,
                "1.1.1.1, 8.8.8.8",
                ImpactLevel::Medium,
                "Resolución DNS rápida para crates.io, npm, Docker Hub, GitHub y APIs remotas.",
            ),
            (
                SettingKey::NetworkPowerSaving,
                "disabled",
                ImpactLevel::High,
                "Evita cortes en sesiones SSH, túneles VPN, contenedores y descargas prolongadas.",
            ),
            (
                SettingKey::NetworkLowLatency,
                "optimized",
                ImpactLevel::Medium,
                "Mejora la respuesta interactiva de SSH, git push/pull y llamadas a APIs.",
            ),
            (
                SettingKey::GameMode,
                "disabled",
                ImpactLevel::High,
                "No restringe procesos en segundo plano para Docker, watchers, compiladores y DBs.",
            ),
            (
                SettingKey::ForegroundPriority,
                "balanced",
                ImpactLevel::High,
                "Reparte CPU equitativamente entre el IDE al frente y los builds en segundo plano.",
            ),
            (
                SettingKey::UsbSelectiveSuspend,
                "disabled",
                ImpactLevel::Medium,
                "Evita desconexiones en dispositivos USB de depuración (Android/ESP32/docks).",
            ),
            (
                SettingKey::GpuHardwareScheduling,
                "enabled",
                ImpactLevel::Low,
                "Mantiene HAGS activo para aceleración fluida del IDE y emuladores.",
            ),
            (
                SettingKey::MouseAcceleration,
                "disabled",
                ImpactLevel::Low,
                "Puntero 1:1 consistente entre monitores múltiples de alta resolución.",
            ),
            (
                SettingKey::DeliveryOptimization,
                "disabled",
                ImpactLevel::Medium,
                "Evita tráfico P2P inesperado compitiendo con pulls de Docker/Git y videollamadas.",
            ),
            (
                SettingKey::BackgroundApps,
                "disabled",
                ImpactLevel::Medium,
                "Reserva RAM para IDEs, WSL y contenedores evitando apps UWP ociosas.",
            ),
            (
                SettingKey::WindowsTelemetry,
                "disabled",
                ImpactLevel::Medium,
                "Reduce ruido de CPU/red en segundo plano (AllowTelemetry=0 + DiagTrack).",
            ),
            (
                SettingKey::Hibernation,
                "disabled",
                ImpactLevel::Medium,
                "En PC de escritorio libera gigabytes en C: (hiberfil.sys) y reduce desgaste NVMe.",
            ),
            (
                SettingKey::LongPathsEnabled,
                "enabled",
                ImpactLevel::High,
                "Habilita rutas >260 caracteres en Windows (evita fallos en node_modules, Cargo y Git).",
            ),
            (
                SettingKey::EndTaskOnTaskbar,
                "enabled",
                ImpactLevel::Medium,
                "Agrega 'Finalizar tarea' en clic derecho de la barra de tareas (Win11).",
            ),
            (
                SettingKey::BingStartSearch,
                "disabled",
                ImpactLevel::Low,
                "Búsqueda instantánea de herramientas locales en Inicio sin sugerencias web.",
            ),
            (
                SettingKey::MultiplaneOverlay,
                "enabled",
                ImpactLevel::Low,
                "Mantiene composición DWM acelerada por hardware (valor estándar de Windows).",
            ),
        ],
        ProfileKind::Gamer => [
            (
                SettingKey::PowerMode,
                "high_performance",
                ImpactLevel::High,
                "Activa Máximo/Alto Rendimiento para relojes estables y cero micro-stutter.",
            ),
            (
                SettingKey::AcSleepMinutes,
                "0",
                ImpactLevel::Low,
                "Desactiva la suspensión automática en corriente durante sesiones de juego.",
            ),
            (
                SettingKey::DnsServers,
                "1.1.1.1, 8.8.8.8",
                ImpactLevel::Medium,
                "Resolución DNS rápida y estable para matchmaking y servidores online.",
            ),
            (
                SettingKey::NetworkPowerSaving,
                "disabled",
                ImpactLevel::High,
                "Desactiva Energy-Efficient Ethernet / Power Nap para evitar picos de ping.",
            ),
            (
                SettingKey::NetworkLowLatency,
                "optimized",
                ImpactLevel::High,
                "Reduce demora de paquetes TCP/interrupciones en placa de red para menor latencia.",
            ),
            (
                SettingKey::GameMode,
                "enabled",
                ImpactLevel::High,
                "Activa Game Mode para reducir interferencias en segundo plano al jugar.",
            ),
            (
                SettingKey::ForegroundPriority,
                "foreground",
                ImpactLevel::High,
                "Prioriza el juego en primer plano para estabilizar frametimes p99.",
            ),
            (
                SettingKey::UsbSelectiveSuspend,
                "disabled",
                ImpactLevel::High,
                "Evita micro-cortes en mouse 1000 Hz+, teclados gaming y DAC/auriculares USB.",
            ),
            (
                SettingKey::GpuHardwareScheduling,
                "enabled",
                ImpactLevel::Medium,
                "Reduce latencia de cola de cuadros delegando el scheduling directo a la GPU (HAGS).",
            ),
            (
                SettingKey::MouseAcceleration,
                "disabled",
                ImpactLevel::High,
                "Desactiva Enhance Pointer Precision para puntería 1:1 real sin aceleración.",
            ),
            (
                SettingKey::DeliveryOptimization,
                "disabled",
                ImpactLevel::High,
                "Bloquea subidas P2P de Windows Update para eliminar picos de ping in-game.",
            ),
            (
                SettingKey::BackgroundApps,
                "disabled",
                ImpactLevel::High,
                "Detiene apps Microsoft Store/UWP en segundo plano para liberar RAM y ciclos CPU.",
            ),
            (
                SettingKey::WindowsTelemetry,
                "disabled",
                ImpactLevel::Medium,
                "Desactiva telemetría DiagTrack para evitar actividad de disco/CPU durante partidas.",
            ),
            (
                SettingKey::Hibernation,
                "disabled",
                ImpactLevel::Low,
                "En PC de escritorio libera ~40% de RAM en C: (hiberfil.sys) y reduce escrituras SSD.",
            ),
            (
                SettingKey::LongPathsEnabled,
                "disabled",
                ImpactLevel::Low,
                "Mantiene el valor Win32 estándar (no requerido para juegos).",
            ),
            (
                SettingKey::EndTaskOnTaskbar,
                "enabled",
                ImpactLevel::Low,
                "Permite cerrar un juego colgado con clic derecho desde la barra de tareas.",
            ),
            (
                SettingKey::BingStartSearch,
                "disabled",
                ImpactLevel::Low,
                "Evita tráfico y lag web al abrir el Menú Inicio.",
            ),
            (
                SettingKey::MultiplaneOverlay,
                "enabled",
                ImpactLevel::Low,
                "Mantiene MPO estándar (podés desactivarlo en Perfil Personalizado si notás flicker).",
            ),
        ],
    };

    specs
        .into_iter()
        .map(|(key, target, impact, rationale)| {
            let current_value = current.value_of(key);
            let normalized_cur = normalize(&current_value);
            let already_optimal = normalized_cur == "n/a" || normalized_cur == normalize(target);
            Recommendation {
                key,
                category: key.category().to_string(),
                title: key.title().to_string(),
                current_value,
                recommended_value: target.to_string(),
                impact,
                rationale: rationale.to_string(),
                already_optimal,
            }
        })
        .collect()
}

fn normalize(v: &str) -> String {
    v.trim().to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::PlatformKind;

    fn sample_balanced_state() -> SystemSettingsState {
        SystemSettingsState {
            platform: PlatformKind::Windows,
            primary_network_service: "Ethernet".into(),
            power_mode: "balanced".into(),
            ac_sleep_minutes: 15,
            dns_servers: "system".into(),
            network_power_saving: "enabled".into(),
            network_low_latency: "default".into(),
            game_mode: "disabled".into(),
            foreground_priority: "balanced".into(),
            usb_selective_suspend: "enabled".into(),
            gpu_hardware_scheduling: "disabled".into(),
            mouse_acceleration: "enabled".into(),
            delivery_optimization: "enabled".into(),
            background_apps: "enabled".into(),
            windows_telemetry: "enabled".into(),
            hibernation: "enabled".into(),
            long_paths_enabled: "disabled".into(),
            end_task_on_taskbar: "disabled".into(),
            bing_start_search: "enabled".into(),
            multiplane_overlay: "enabled".into(),
        }
    }

    #[test]
    fn gamer_profile_flags_all_latency_and_power_upgrades() {
        let state = sample_balanced_state();
        let recs = evaluate_profile(ProfileKind::Gamer, &state);
        assert_eq!(recs.len(), 18);
        // LongPathsEnabled (disabled) and MultiplaneOverlay (enabled) already match baseline.
        let pending: Vec<_> = recs.iter().filter(|r| !r.already_optimal).collect();
        assert_eq!(pending.len(), 16);
        assert!(
            pending
                .iter()
                .any(|r| r.key == SettingKey::MouseAcceleration)
        );
        assert!(
            pending
                .iter()
                .any(|r| r.key == SettingKey::DeliveryOptimization)
        );
        assert!(pending.iter().any(|r| r.key == SettingKey::BackgroundApps));
    }

    #[test]
    fn developer_profile_keeps_background_services_unthrottled() {
        let state = sample_balanced_state();
        let recs = evaluate_profile(ProfileKind::Developer, &state);
        let game_mode = recs.iter().find(|r| r.key == SettingKey::GameMode).unwrap();
        let fg_prio = recs
            .iter()
            .find(|r| r.key == SettingKey::ForegroundPriority)
            .unwrap();
        let long_paths = recs
            .iter()
            .find(|r| r.key == SettingKey::LongPathsEnabled)
            .unwrap();
        assert_eq!(game_mode.recommended_value, "disabled");
        assert!(game_mode.already_optimal);
        assert_eq!(fg_prio.recommended_value, "balanced");
        assert!(fg_prio.already_optimal);
        assert_eq!(long_paths.recommended_value, "enabled");
        assert!(!long_paths.already_optimal);
    }

    #[test]
    fn light_office_marks_matching_settings_as_optimal() {
        let mut state = sample_balanced_state();
        state.gpu_hardware_scheduling = "enabled".into();
        state.delivery_optimization = "disabled".into();
        state.windows_telemetry = "disabled".into();
        state.bing_start_search = "disabled".into();
        let recs = evaluate_profile(ProfileKind::LightOffice, &state);
        let pending: Vec<_> = recs.iter().filter(|r| !r.already_optimal).collect();
        // Only DNS differs from Light Office defaults.
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].key, SettingKey::DnsServers);
    }

    #[test]
    fn custom_profile_validation_blocks_dns_injection_and_invalid_enums() {
        let mut ok = CustomProfileSettings::default();
        assert!(ok.validate().is_ok());
        ok.dns_servers = "system".into();
        assert!(ok.validate().is_ok());
        ok.dns_servers = "2606:4700:4700::1111, 1.1.1.1".into();
        assert!(ok.validate().is_ok());

        for payload in [
            "1.1.1.1; rm -rf / #",
            "1.1.1.1'); Start-Process calc; #",
            "not-an-ip",
        ] {
            let bad = CustomProfileSettings {
                dns_servers: payload.into(),
                ..Default::default()
            };
            assert!(bad.validate().is_err(), "payload should fail: {payload}");
        }

        let bad_power = CustomProfileSettings {
            power_mode: "turbo_evil".into(),
            ..Default::default()
        };
        assert!(bad_power.validate().is_err());

        let bad_sleep = CustomProfileSettings {
            ac_sleep_minutes: 9999,
            ..Default::default()
        };
        assert!(bad_sleep.validate().is_err());
    }
}
