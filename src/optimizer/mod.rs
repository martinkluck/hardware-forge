//! Safe optimization applier and JSON snapshot store for 1-click rollback.
//!
//! Every optimization batch saves a complete pre-change [`ConfigSnapshot`] to
//! disk before invoking [`SystemAdapter::execute_plan`], ensuring the user can
//! always revert their machine to its exact prior state.

use crate::platform::{
    ExecutionReport, SettingChange, SettingKey, SystemAdapter, SystemSettingsState,
};
use crate::profiles::ProfileKind;
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// Persisted backup of OS settings captured immediately prior to applying changes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigSnapshot {
    pub id: String,
    pub created_at: DateTime<Utc>,
    pub profile_label: String,
    pub applied_keys: Vec<SettingKey>,
    pub previous_state: SystemSettingsState,
}

/// Manages snapshot storage, plan execution, and 1-click rollback.
pub struct Optimizer {
    snapshots_dir: PathBuf,
}

impl Optimizer {
    /// Creates an optimizer storing snapshots under the platform's app data dir.
    pub fn default_store() -> Self {
        let base = dirs::data_local_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("HardwareForge")
            .join("snapshots");
        Self {
            snapshots_dir: base,
        }
    }

    /// Creates an optimizer rooted at a custom directory (used in tests).
    pub fn with_dir(snapshots_dir: PathBuf) -> Self {
        Self { snapshots_dir }
    }

    /// Returns the path where rollback snapshots are persisted.
    pub fn snapshots_dir(&self) -> &Path {
        &self.snapshots_dir
    }

    /// Lists all saved snapshots ordered from newest to oldest.
    pub fn list_snapshots(&self) -> Result<Vec<ConfigSnapshot>> {
        if !self.snapshots_dir.exists() {
            return Ok(Vec::new());
        }
        let mut items = Vec::new();
        for entry in fs::read_dir(&self.snapshots_dir)? {
            let path = entry?.path();
            if path.extension().and_then(|e| e.to_str()) == Some("json") {
                match fs::read_to_string(&path)
                    .map_err(anyhow::Error::from)
                    .and_then(|content| {
                        serde_json::from_str::<ConfigSnapshot>(&content)
                            .map_err(anyhow::Error::from)
                    }) {
                    Ok(snap) => items.push(snap),
                    Err(err) => {
                        eprintln!(
                            "[HardwareForge] Snapshot corrupto o ilegible ({}): {err}",
                            path.display()
                        );
                    }
                }
            }
        }
        items.sort_by_key(|a| std::cmp::Reverse(a.created_at));
        Ok(items)
    }

    /// Saves a rollback snapshot and applies `changes` via `adapter`.
    pub fn apply_changes(
        &self,
        adapter: &dyn SystemAdapter,
        profile: ProfileKind,
        previous_state: &SystemSettingsState,
        changes: &[SettingChange],
    ) -> Result<(ConfigSnapshot, ExecutionReport)> {
        fs::create_dir_all(&self.snapshots_dir)
            .with_context(|| "No se pudo crear el directorio de snapshots")?;

        let now = Utc::now();
        let id = format!("{}-{}", now.format("%Y%m%d-%H%M%S-%3f"), profile.slug());
        let snapshot = ConfigSnapshot {
            id: id.clone(),
            created_at: now,
            profile_label: profile.title().to_string(),
            applied_keys: changes.iter().map(|c| c.key).collect(),
            previous_state: previous_state.clone(),
        };

        let snapshot_path = self.snapshots_dir.join(format!("{id}.json"));
        let json = serde_json::to_string_pretty(&snapshot)?;
        fs::write(&snapshot_path, json).with_context(|| {
            format!("No se pudo guardar snapshot en {}", snapshot_path.display())
        })?;

        let plan = adapter.build_apply_plan(changes);
        let report = match adapter.execute_plan(&plan) {
            Ok(rep) => rep,
            Err(err) => {
                let _ = fs::remove_file(&snapshot_path);
                return Err(err);
            }
        };
        let lower_err = report.stderr.to_ascii_lowercase();
        let was_canceled = lower_err.contains("cancelada")
            || lower_err.contains("user canceled")
            || lower_err.contains("(-128)");
        if !report.succeeded && report.applied_count == 0 && was_canceled {
            let _ = fs::remove_file(&snapshot_path);
        }
        Ok((snapshot, report))
    }

    /// Captures a manual baseline snapshot of all managed OS settings without
    /// modifying the host, so the user can always return to this exact point.
    pub fn create_manual_snapshot(
        &self,
        label: &str,
        current_state: &SystemSettingsState,
    ) -> Result<ConfigSnapshot> {
        fs::create_dir_all(&self.snapshots_dir)
            .with_context(|| "No se pudo crear el directorio de snapshots")?;

        let now = Utc::now();
        let id = format!("{}-manual", now.format("%Y%m%d-%H%M%S-%3f"));
        let all_keys = SettingKey::ALL.to_vec();
        let snapshot = ConfigSnapshot {
            id: id.clone(),
            created_at: now,
            profile_label: label.to_string(),
            applied_keys: all_keys,
            previous_state: current_state.clone(),
        };

        let snapshot_path = self.snapshots_dir.join(format!("{id}.json"));
        fs::write(&snapshot_path, serde_json::to_string_pretty(&snapshot)?).with_context(|| {
            format!("No se pudo guardar snapshot en {}", snapshot_path.display())
        })?;
        Ok(snapshot)
    }

    /// Deletes a persisted snapshot JSON file by its `id`.
    pub fn delete_snapshot(&self, id: &str) -> Result<()> {
        let path = self.snapshots_dir.join(format!("{id}.json"));
        if path.exists() {
            fs::remove_file(&path)
                .with_context(|| format!("No se pudo eliminar {}", path.display()))?;
        }
        Ok(())
    }

    /// Reverts the settings touched by `snapshot` back to `snapshot.previous_state`.
    pub fn rollback_snapshot(
        &self,
        adapter: &dyn SystemAdapter,
        snapshot: &ConfigSnapshot,
        current_state: &SystemSettingsState,
    ) -> Result<ExecutionReport> {
        let restore_changes: Vec<SettingChange> = snapshot
            .applied_keys
            .iter()
            .filter(|&&key| {
                !snapshot
                    .previous_state
                    .value_of(key)
                    .eq_ignore_ascii_case("n/a")
            })
            .map(|&key| {
                snapshot
                    .previous_state
                    .change_to_restore(key, current_state.value_of(key))
            })
            .collect();

        let plan = adapter.build_apply_plan(&restore_changes);
        adapter.execute_plan(&plan)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::PlatformKind;
    use crate::platform::fake::FakeSystemAdapter;
    use crate::profiles::evaluate_profile;
    use tempfile::TempDir;

    #[test]
    fn apply_and_rollback_restores_exact_previous_state() {
        let initial = SystemSettingsState {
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
        };

        let adapter = FakeSystemAdapter::new(initial.clone());
        let temp = TempDir::new().expect("temp dir");
        let optimizer = Optimizer::with_dir(temp.path().to_path_buf());

        let recs = evaluate_profile(ProfileKind::Gamer, &initial);
        let changes: Vec<_> = recs
            .iter()
            .filter(|r| !r.already_optimal)
            .map(|r| r.to_change(&initial.primary_network_service))
            .collect();

        let (snapshot, apply_report) = optimizer
            .apply_changes(&adapter, ProfileKind::Gamer, &initial, &changes)
            .expect("apply");
        assert!(apply_report.succeeded);
        assert_eq!(
            adapter.read_system_state().unwrap().power_mode,
            "high_performance"
        );

        let listed = optimizer.list_snapshots().expect("list");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, snapshot.id);

        let after_apply = adapter.read_system_state().unwrap();
        let rb_report = optimizer
            .rollback_snapshot(&adapter, &snapshot, &after_apply)
            .expect("rollback");
        assert!(rb_report.succeeded);

        let restored = adapter.read_system_state().unwrap();
        assert_eq!(restored, initial);
    }
}
