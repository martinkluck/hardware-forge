//! Performance profiles and recommendation diff engine.
//!
//! Translates the user's workload goal (**Oficina Liviano**, **Oficina Pesado**,
//! **Desarrollador**, or **Gamer**) into concrete, auditable OS setting targets
//! and compares them against the live [`SystemSettingsState`].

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
        }
    }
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
        if !ALLOWED_TOGGLE.contains(&self.network_power_saving.as_str()) {
            bail!(
                "network_power_saving inválido: '{}'",
                self.network_power_saving
            );
        }
        if !ALLOWED_LATENCY.contains(&self.network_low_latency.as_str()) {
            bail!(
                "network_low_latency inválido: '{}'",
                self.network_low_latency
            );
        }
        if !ALLOWED_TOGGLE.contains(&self.game_mode.as_str()) {
            bail!("game_mode inválido: '{}'", self.game_mode);
        }
        if !ALLOWED_PRIO.contains(&self.foreground_priority.as_str()) {
            bail!(
                "foreground_priority inválido: '{}'",
                self.foreground_priority
            );
        }
        if !ALLOWED_TOGGLE.contains(&self.usb_selective_suspend.as_str()) {
            bail!(
                "usb_selective_suspend inválido: '{}'",
                self.usb_selective_suspend
            );
        }
        if !ALLOWED_TOGGLE.contains(&self.gpu_hardware_scheduling.as_str()) {
            bail!(
                "gpu_hardware_scheduling inválido: '{}'",
                self.gpu_hardware_scheduling
            );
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
            SettingKey::NetworkPowerSaving => {
                self.network_power_saving = if self.network_power_saving == "disabled" {
                    "enabled".into()
                } else {
                    "disabled".into()
                };
            }
            SettingKey::NetworkLowLatency => {
                self.network_low_latency = if self.network_low_latency == "optimized" {
                    "default".into()
                } else {
                    "optimized".into()
                };
            }
            SettingKey::GameMode => {
                self.game_mode = if self.game_mode == "enabled" {
                    "disabled".into()
                } else {
                    "enabled".into()
                };
            }
            SettingKey::ForegroundPriority => {
                self.foreground_priority = if self.foreground_priority == "foreground" {
                    "balanced".into()
                } else {
                    "foreground".into()
                };
            }
            SettingKey::UsbSelectiveSuspend => {
                self.usb_selective_suspend = if self.usb_selective_suspend == "disabled" {
                    "enabled".into()
                } else {
                    "disabled".into()
                };
            }
            SettingKey::GpuHardwareScheduling => {
                self.gpu_hardware_scheduling = if self.gpu_hardware_scheduling == "enabled" {
                    "disabled".into()
                } else {
                    "enabled".into()
                };
            }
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

    /// Display name in Spanish.
    pub fn title(self) -> &'static str {
        match self {
            Self::LightOffice => "Oficina Liviano",
            Self::HeavyOffice => "Oficina Pesado",
            Self::Developer => "Desarrollador",
            Self::Gamer => "Gamer",
            Self::Custom => "Personalizado",
        }
    }

    /// Short workload summary explaining when to choose this profile.
    pub fn description(self) -> &'static str {
        match self {
            Self::LightOffice => {
                "Word, navegador y reuniones. Prioriza silencio térmico, eficiencia y batería."
            }
            Self::HeavyOffice => {
                "Excel pesados, macros y multitarea exigente. Prioriza respuesta sostenida al frente."
            }
            Self::Developer => {
                "IDEs, compilaciones, Docker y SSH. Alto rendimiento sin estrangular procesos en segundo plano."
            }
            Self::Gamer => {
                "Máximo rendimiento, baja latencia de red (DNS + TCP) y prioridad total a la ventana activa."
            }
            Self::Custom => {
                "Configuración editable a medida, exportable e importable en JSON entre equipos."
            }
        }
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
    pub fn label(self) -> &'static str {
        match self {
            Self::High => "Impacto Alto",
            Self::Medium => "Impacto Medio",
            Self::Low => "Impacto Bajo",
        }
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
    let specs: [(SettingKey, &str, ImpactLevel, &str); 9] = match profile {
        ProfileKind::Custom => [
            (
                SettingKey::PowerMode,
                &custom.power_mode,
                ImpactLevel::High,
                "Valor personalizado de plan de energía (clic en el botón Editar para ciclar).",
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
        ],
        ProfileKind::LightOffice => [
            (
                SettingKey::PowerMode,
                "balanced",
                ImpactLevel::High,
                "Mantiene eficiencia energética y ventiladores silenciosos sin sacrificar fluidez en Word y navegador.",
            ),
            (
                SettingKey::AcSleepMinutes,
                "15",
                ImpactLevel::Low,
                "Suspende pantalla tras 15 min de inactividad en AC para ahorrar energía y prolongar vida útil.",
            ),
            (
                SettingKey::DnsServers,
                "1.1.1.1, 8.8.8.8",
                ImpactLevel::Medium,
                "Acelera apertura de páginas web y servicios en la nube frente al DNS por defecto del ISP.",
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
                "Reduce latencia al trabajar con planillas en la nube, SharePoint y correo corporativo.",
            ),
            (
                SettingKey::NetworkPowerSaving,
                "disabled",
                ImpactLevel::Medium,
                "Desactiva micro-cortes de ahorro energético en la placa de red durante transferencias sostenidas.",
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
                "Asigna prioridad de planificación a la ventana activa (Excel/Word) para respuesta inmediata.",
            ),
            (
                SettingKey::UsbSelectiveSuspend,
                "disabled",
                ImpactLevel::Low,
                "Evita cortes en hubs USB, docks y periféricos durante sesiones de oficina pesadas.",
            ),
            (
                SettingKey::GpuHardwareScheduling,
                "enabled",
                ImpactLevel::Low,
                "Mantiene aceleración de interfaz y gráficos pesados gestionada por la GPU.",
            ),
        ],
        ProfileKind::Developer => [
            (
                SettingKey::PowerMode,
                "high_performance",
                ImpactLevel::High,
                "Mantiene frecuencia sostenida en compilaciones (Cargo/Node/Docker) y suites de tests.",
            ),
            (
                SettingKey::AcSleepMinutes,
                "0",
                ImpactLevel::Medium,
                "Evita que el equipo se suspenda en corriente durante builds largos, contenedores o servidores locales.",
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
                "No restringe procesos en segundo plano para que Docker, watchers, compiladores y DBs corran a plena capacidad.",
            ),
            (
                SettingKey::ForegroundPriority,
                "balanced",
                ImpactLevel::High,
                "Reparte CPU equitativamente entre el IDE en primer plano y los builds/servicios en segundo plano.",
            ),
            (
                SettingKey::UsbSelectiveSuspend,
                "disabled",
                ImpactLevel::Medium,
                "Evita desconexiones en dispositivos USB de depuración (Android/ESP32/docks/teclados).",
            ),
            (
                SettingKey::GpuHardwareScheduling,
                "enabled",
                ImpactLevel::Low,
                "Mantiene HAGS activo para aceleración fluida del IDE y emuladores.",
            ),
        ],
        ProfileKind::Gamer => [
            (
                SettingKey::PowerMode,
                "high_performance",
                ImpactLevel::High,
                "Mantiene relojes de CPU estables y elimina estados de bajo consumo que generan micro-stutter.",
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
                "Activa el modo de rendimiento interactivo evitando pausas de procesos en segundo plano.",
            ),
            (
                SettingKey::ForegroundPriority,
                "foreground",
                ImpactLevel::High,
                "Prioriza el proceso activo en primer plano para estabilizar frametimes p99.",
            ),
            (
                SettingKey::UsbSelectiveSuspend,
                "disabled",
                ImpactLevel::High,
                "Evita micro-cortes de energía en mouse 1000 Hz+, teclados gaming y auriculares/DAC USB.",
            ),
            (
                SettingKey::GpuHardwareScheduling,
                "enabled",
                ImpactLevel::Medium,
                "Reduce latencia de cola de cuadros delegando el scheduling directamente a la GPU (HAGS).",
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
        }
    }

    #[test]
    fn gamer_profile_flags_all_latency_and_power_upgrades() {
        let state = sample_balanced_state();
        let recs = evaluate_profile(ProfileKind::Gamer, &state);
        assert_eq!(recs.len(), 9);
        assert!(recs.iter().all(|r| !r.already_optimal));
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
        assert_eq!(game_mode.recommended_value, "disabled");
        assert!(game_mode.already_optimal);
        assert_eq!(fg_prio.recommended_value, "balanced");
        assert!(fg_prio.already_optimal);
    }

    #[test]
    fn light_office_marks_matching_settings_as_optimal() {
        let mut state = sample_balanced_state();
        state.gpu_hardware_scheduling = "enabled".into();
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
