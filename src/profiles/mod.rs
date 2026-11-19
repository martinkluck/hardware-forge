//! Performance profiles and recommendation diff engine.
//!
//! Translates the user's workload goal (**Oficina Liviano**, **Oficina Pesado**,
//! **Desarrollador**, or **Gamer**) into concrete, auditable OS setting targets
//! and compares them against the live [`SystemSettingsState`].

use crate::platform::{SettingChange, SettingKey, SystemSettingsState};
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
}

impl ProfileKind {
    /// All available profiles in 2x2 display order.
    pub const ALL: [ProfileKind; 4] = [
        Self::LightOffice,
        Self::HeavyOffice,
        Self::Developer,
        Self::Gamer,
    ];

    /// Display name in Spanish.
    pub fn title(self) -> &'static str {
        match self {
            Self::LightOffice => "Oficina Liviano",
            Self::HeavyOffice => "Oficina Pesado",
            Self::Developer => "Desarrollador",
            Self::Gamer => "Gamer",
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
        }
    }

    /// Slug used in snapshot filenames and config files.
    pub fn slug(self) -> &'static str {
        match self {
            Self::LightOffice => "oficina-liviano",
            Self::HeavyOffice => "oficina-pesado",
            Self::Developer => "desarrollador",
            Self::Gamer => "gamer",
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

/// Evaluates all managed OS settings for `profile` against `current` host state.
pub fn evaluate_profile(
    profile: ProfileKind,
    current: &SystemSettingsState,
) -> Vec<Recommendation> {
    let specs: Vec<(SettingKey, &str, ImpactLevel, &str)> = match profile {
        ProfileKind::LightOffice => vec![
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
        ],
        ProfileKind::HeavyOffice => vec![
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
        ],
        ProfileKind::Developer => vec![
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
        ],
        ProfileKind::Gamer => vec![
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
        ],
    };

    specs
        .into_iter()
        .map(|(key, target, impact, rationale)| {
            let current_value = current.value_of(key);
            let already_optimal = normalize(&current_value) == normalize(target);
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
            platform: PlatformKind::MacOs,
            primary_network_service: "Wi-Fi".into(),
            power_mode: "balanced".into(),
            ac_sleep_minutes: 15,
            dns_servers: "system".into(),
            network_power_saving: "enabled".into(),
            network_low_latency: "default".into(),
            game_mode: "disabled".into(),
            foreground_priority: "balanced".into(),
        }
    }

    #[test]
    fn gamer_profile_flags_all_latency_and_power_upgrades() {
        let state = sample_balanced_state();
        let recs = evaluate_profile(ProfileKind::Gamer, &state);
        assert_eq!(recs.len(), 7);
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
        let state = sample_balanced_state();
        let recs = evaluate_profile(ProfileKind::LightOffice, &state);
        let pending: Vec<_> = recs.iter().filter(|r| !r.already_optimal).collect();
        // Only DNS differs from Light Office defaults.
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].key, SettingKey::DnsServers);
    }
}
