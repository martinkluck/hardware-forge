//! Persistent benchmark history and "Before vs After" delta comparison.
//!
//! Stores completed test scores in `HardwareForge/benchmark-history.json` so
//! users can objectively verify whether applying a performance profile improved
//! CPU, RAM, Disk, Network, or GPU metrics.

use crate::benchmarks::{TestKind, TestResult};
use anyhow::Result;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

const MAX_HISTORY_ENTRIES: usize = 40;

/// Single recorded score for a diagnostic test.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub recorded_at: DateTime<Utc>,
    pub kind: TestKind,
    pub score: f64,
    pub primary_metric: String,
}

/// Persisted benchmark history store.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BenchmarkHistory {
    pub entries: Vec<HistoryEntry>,
}

impl BenchmarkHistory {
    /// Default on-disk location for benchmark history.
    pub fn default_path() -> PathBuf {
        dirs::data_local_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("HardwareForge")
            .join("benchmark-history.json")
    }

    /// Loads history from `path` (logging corruption if the file exists but cannot be parsed).
    pub fn load_from(path: &PathBuf) -> Self {
        if !path.exists() {
            return Self::default();
        }
        match fs::read_to_string(path)
            .map_err(anyhow::Error::from)
            .and_then(|raw| serde_json::from_str::<Self>(&raw).map_err(anyhow::Error::from))
        {
            Ok(hist) => hist,
            Err(err) => {
                eprintln!(
                    "[HardwareForge] Historial de benchmarks corrupto o ilegible ({}): {err}",
                    path.display()
                );
                Self::default()
            }
        }
    }

    /// Loads history from the default app data directory.
    pub fn load() -> Self {
        Self::load_from(&Self::default_path())
    }

    /// Saves history to `path`, creating parent directories as needed.
    pub fn save_to(&self, path: &PathBuf) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, serde_json::to_string_pretty(self)?)?;
        Ok(())
    }

    /// Appends a completed test result (if it has a numeric score) and trims old entries.
    pub fn record(&mut self, result: &TestResult) {
        let Some(score) = result.numeric_score else {
            return;
        };
        self.entries.push(HistoryEntry {
            recorded_at: Utc::now(),
            kind: result.kind,
            score,
            primary_metric: result.primary_metric.clone(),
        });
        if self.entries.len() > MAX_HISTORY_ENTRIES {
            let overflow = self.entries.len() - MAX_HISTORY_ENTRIES;
            self.entries.drain(0..overflow);
        }
    }

    /// Returns the most recent previous entry for each [`TestKind`].
    pub fn latest_by_kind(&self) -> HashMap<TestKind, HistoryEntry> {
        let mut map = HashMap::new();
        for entry in &self.entries {
            map.insert(entry.kind, entry.clone());
        }
        map
    }

    /// Returns up to `limit` most recent entries for `kind`, ordered newest first.
    pub fn recent_for_kind(&self, kind: TestKind, limit: usize) -> Vec<HistoryEntry> {
        self.entries
            .iter()
            .rev()
            .filter(|e| e.kind == kind)
            .take(limit)
            .cloned()
            .collect()
    }

    /// Computes a human-readable delta comparing `current_score` against the
    /// previous recorded run for `kind`.
    pub fn format_delta(
        kind: TestKind,
        previous_score: f64,
        current_score: f64,
    ) -> Option<(String, bool)> {
        if previous_score <= 0.0001 {
            return None;
        }
        let diff = current_score - previous_score;
        let pct = (diff / previous_score) * 100.0;
        if pct.abs() < 0.5 {
            return Some(("= sin cambio vs anterior".into(), true));
        }

        // For NetworkLatency, lower ms is better; for all other tests, higher is better.
        let lower_is_better = kind == TestKind::NetworkLatency;
        let improved = if lower_is_better {
            diff < 0.0
        } else {
            diff > 0.0
        };

        let label = if lower_is_better {
            format!("{diff:+.1} ms ({pct:+.0}%) vs anterior")
        } else {
            format!("{pct:+.1}% vs anterior")
        };
        Some((label, improved))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::HealthStatus;
    use tempfile::TempDir;

    #[test]
    fn records_persists_and_computes_deltas() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("history.json");
        let mut hist = BenchmarkHistory::default();

        let res = TestResult {
            kind: TestKind::CpuStress,
            status: HealthStatus::Pass,
            primary_metric: "1000.0 Mops/s".into(),
            details: "ok".into(),
            what_was_tested: vec![],
            why_verdict: "ok".into(),
            suggested_action: "ok".into(),
            numeric_score: Some(1000.0),
            duration_ms: 4000,
        };
        hist.record(&res);
        hist.save_to(&path).unwrap();

        let loaded = BenchmarkHistory::load_from(&path);
        assert_eq!(loaded.entries.len(), 1);

        let (delta_cpu, improved_cpu) =
            BenchmarkHistory::format_delta(TestKind::CpuStress, 1000.0, 1100.0).unwrap();
        assert!(improved_cpu);
        assert!(delta_cpu.contains("+10.0%"));

        let (delta_net, improved_net) =
            BenchmarkHistory::format_delta(TestKind::NetworkLatency, 25.0, 12.5).unwrap();
        assert!(improved_net);
        assert!(delta_net.contains("-12.5 ms"));
    }
}
