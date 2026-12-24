//! Headless CLI diagnostic modes for HardwareForge.
//!
//! Provides a non-interactive command-line interface that runs without opening a
//! GPUI window:
//! - `--help` / `-h`: localized CLI help text (`es`, `en`, `pt-BR`).
//! - `--version` / `-V`: compiled version and host platform.
//! - `--diagnose [--json]`: live telemetry snapshot + SMART inventory + quick
//!   CPU/RAM/Frame-Pacing checks as structured JSON.
//! - `--export-report <path>`: localized HTML (`.html`/`.htm`) or Markdown report.
//! - `--profile-diff <light-office|heavy-office|developer|gamer> [--json]`:
//!   read-only evaluation of a performance profile against live OS state.
//! - `--read-smart <path>`: raw SMART JSON dump (used by elevated helpers and scripts).

use crate::benchmarks::{
    TestKind, TestResult, run_cpu_stress, run_frame_pacing, run_ram_integrity,
};
use crate::config::AppConfig;
use crate::hardware::smart::{DiskSmartReport, scan_disks_smart, write_smart_report_to_file};
use crate::hardware::{HardwareSnapshot, HealthStatus, TelemetryCollector};
use crate::i18n::{self, Locale};
use crate::platform::{PlatformKind, SystemSettingsState, native_adapter};
use crate::profiles::{ProfileKind, Recommendation, evaluate_profile};
use crate::updater::CURRENT_VERSION;
use anyhow::{Context, Result};
use chrono::Local;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// Parsed CLI command, or [`CliCommand::Gui`] when no headless flag was passed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliCommand {
    /// Launch the interactive GPUI desktop application.
    Gui,
    /// Print version and platform (`--version` / `-V`).
    Version,
    /// Print localized CLI usage help (`--help` / `-h`).
    Help,
    /// Write physical drive SMART JSON to `path` (`--read-smart <path>`).
    ReadSmart { path: PathBuf },
    /// Collect live telemetry, SMART inventory, and quick benchmarks (`--diagnose [--json]`).
    Diagnose { json: bool },
    /// Export a localized HTML or Markdown report to `path` (`--export-report <path>`).
    ExportReport { path: PathBuf },
    /// Evaluate a performance profile against live OS state without mutating anything.
    ProfileDiff { profile: ProfileKind, json: bool },
}

/// Invalid CLI usage error (exit code `2`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliUsageError {
    pub message: String,
}

impl CliUsageError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for CliUsageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CliUsageError {}

/// Structured JSON payload emitted by `--diagnose` / `--diagnose --json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticReport {
    pub version: String,
    pub generated_at: String,
    pub platform: PlatformKind,
    pub hardware: HardwareSnapshot,
    pub smart_disks: Vec<DiskSmartReport>,
    pub benchmarks: Vec<TestResult>,
}

/// Structured read-only diff payload emitted by `--profile-diff <profile> --json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileDiffReport {
    pub profile: ProfileKind,
    pub profile_slug: String,
    pub platform: PlatformKind,
    pub total_settings: usize,
    pub pending_count: usize,
    pub optimal_count: usize,
    pub pending: Vec<Recommendation>,
    pub optimal: Vec<Recommendation>,
}

/// Resolves a CLI profile slug (English or localized) into a built-in [`ProfileKind`].
pub fn resolve_profile_slug(slug: &str) -> Option<ProfileKind> {
    match slug.trim().to_ascii_lowercase().as_str() {
        "light-office" | "light_office" | "oficina-liviano" => Some(ProfileKind::LightOffice),
        "heavy-office" | "heavy_office" | "oficina-pesado" => Some(ProfileKind::HeavyOffice),
        "developer" | "dev" | "desarrollador" => Some(ProfileKind::Developer),
        "gamer" | "gaming" => Some(ProfileKind::Gamer),
        _ => None,
    }
}

/// Canonical CLI slug for a built-in [`ProfileKind`].
fn canonical_cli_slug(profile: ProfileKind) -> &'static str {
    match profile {
        ProfileKind::LightOffice => "light-office",
        ProfileKind::HeavyOffice => "heavy-office",
        ProfileKind::Developer => "developer",
        ProfileKind::Gamer => "gamer",
        ProfileKind::Custom => "custom",
    }
}

/// Parses CLI arguments (excluding `argv[0]`) into a [`CliCommand`].
///
/// Returns [`CliUsageError`] (which maps to exit code `2`) on unknown flags,
/// missing required values, or unrecognized profile slugs.
pub fn parse_cli_args<I, S>(args: I) -> std::result::Result<CliCommand, CliUsageError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let raw: Vec<String> = args
        .into_iter()
        .map(|s| s.as_ref().to_string())
        // macOS LaunchServices passes `-psn_0_...` when opening a `.app` bundle from Finder.
        .filter(|s| !s.starts_with("-psn_"))
        .collect();

    if raw.is_empty() {
        return Ok(CliCommand::Gui);
    }

    if raw.iter().any(|a| a == "--version" || a == "-V") {
        return Ok(CliCommand::Version);
    }

    if raw.iter().any(|a| a == "--help" || a == "-h") {
        return Ok(CliCommand::Help);
    }

    let mut json_flag = false;
    let mut mode: Option<CliCommand> = None;
    let mut i = 0usize;

    while i < raw.len() {
        match raw[i].as_str() {
            "--json" => {
                json_flag = true;
                i += 1;
            }
            "--diagnose" => {
                if mode.is_some() {
                    return Err(CliUsageError::new(
                        "Multiple headless commands cannot be combined. Use --help for usage.",
                    ));
                }
                mode = Some(CliCommand::Diagnose { json: true });
                i += 1;
            }
            "--read-smart" => {
                if mode.is_some() {
                    return Err(CliUsageError::new(
                        "Multiple headless commands cannot be combined. Use --help for usage.",
                    ));
                }
                let path = require_value(&raw, i, "--read-smart <path>")?;
                mode = Some(CliCommand::ReadSmart {
                    path: PathBuf::from(path),
                });
                i += 2;
            }
            "--export-report" => {
                if mode.is_some() {
                    return Err(CliUsageError::new(
                        "Multiple headless commands cannot be combined. Use --help for usage.",
                    ));
                }
                let path = require_value(&raw, i, "--export-report <path>")?;
                mode = Some(CliCommand::ExportReport {
                    path: PathBuf::from(path),
                });
                i += 2;
            }
            "--profile-diff" => {
                if mode.is_some() {
                    return Err(CliUsageError::new(
                        "Multiple headless commands cannot be combined. Use --help for usage.",
                    ));
                }
                let slug = require_value(
                    &raw,
                    i,
                    "--profile-diff <light-office|heavy-office|developer|gamer>",
                )?;
                let profile = resolve_profile_slug(slug).ok_or_else(|| {
                    CliUsageError::new(format!(
                        "Unknown profile '{slug}'. Expected one of: light-office, heavy-office, developer, gamer."
                    ))
                })?;
                mode = Some(CliCommand::ProfileDiff {
                    profile,
                    json: false,
                });
                i += 2;
            }
            other => {
                return Err(CliUsageError::new(format!(
                    "Unknown argument '{other}'. Run with --help to see supported options."
                )));
            }
        }
    }

    match mode {
        Some(CliCommand::ProfileDiff { profile, .. }) => Ok(CliCommand::ProfileDiff {
            profile,
            json: json_flag,
        }),
        Some(CliCommand::Diagnose { .. }) => Ok(CliCommand::Diagnose { json: true }),
        Some(cmd) if !json_flag => Ok(cmd),
        Some(_) => Err(CliUsageError::new(
            "--json is only valid with --diagnose or --profile-diff.",
        )),
        None => Err(CliUsageError::new(
            "--json requires --diagnose or --profile-diff. Run with --help for usage.",
        )),
    }
}

fn require_value<'a>(
    raw: &'a [String],
    flag_idx: usize,
    usage: &str,
) -> std::result::Result<&'a str, CliUsageError> {
    match raw.get(flag_idx + 1).map(String::as_str) {
        Some(val) if !val.trim().is_empty() && !val.starts_with('-') => Ok(val),
        _ => Err(CliUsageError::new(format!(
            "Missing required argument for {usage}."
        ))),
    }
}

/// Renders localized CLI usage help for `locale`.
pub fn render_help(locale: Locale) -> String {
    let platform = PlatformKind::current().label();
    match locale {
        Locale::Es => format!(
            "HardwareForge {CURRENT_VERSION} ({platform})\n\
Diagnóstico de hardware, benchmarks activos y optimización reversible de perfiles.\n\n\
USO:\n\
  hardware-forge [OPCIONES]\n\n\
OPCIONES:\n\
  -h, --help                                   Muestra esta ayuda y sale\n\
  -V, --version                                Muestra la versión compilada y sale\n\
      --diagnose [--json]                      Recolecta telemetría, SMART y pruebas rápidas (CPU/RAM/FramePacing) en JSON\n\
      --export-report <ruta>                   Exporta un reporte localizado HTML (.html/.htm) o Markdown en <ruta>\n\
      --profile-diff <perfil> [--json]         Evalúa un perfil sin modificar el sistema (solo lectura)\n\
                                               Perfiles: light-office | heavy-office | developer | gamer\n\
      --read-smart <ruta>                      Guarda el inventario SMART/NVMe en JSON en <ruta>\n\n\
Sin opciones, inicia la interfaz gráfica GPUI."
        ),
        Locale::En => format!(
            "HardwareForge {CURRENT_VERSION} ({platform})\n\
Hardware diagnostics, active benchmarks, and reversible performance profile optimization.\n\n\
USAGE:\n\
  hardware-forge [OPTIONS]\n\n\
OPTIONS:\n\
  -h, --help                                   Print this help message and exit\n\
  -V, --version                                Print compiled version and exit\n\
      --diagnose [--json]                      Collect live telemetry, SMART disks, and quick CPU/RAM/FramePacing checks as JSON\n\
      --export-report <path>                   Export a localized HTML (.html/.htm) or Markdown report to <path>\n\
      --profile-diff <profile> [--json]        Evaluate a profile against current OS state without mutating anything\n\
                                               Profiles: light-office | heavy-office | developer | gamer\n\
      --read-smart <path>                      Dump physical drive SMART/NVMe JSON to <path>\n\n\
With no options, launches the GPUI desktop application."
        ),
        Locale::PtBr => format!(
            "HardwareForge {CURRENT_VERSION} ({platform})\n\
Diagnóstico de hardware, benchmarks ativos e otimização reversível de perfis.\n\n\
USO:\n\
  hardware-forge [OPÇÕES]\n\n\
OPÇÕES:\n\
  -h, --help                                   Mostra esta ajuda e sai\n\
  -V, --version                                Mostra a versão compilada e sai\n\
      --diagnose [--json]                      Coleta telemetria, discos SMART e testes rápidos (CPU/RAM/FramePacing) em JSON\n\
      --export-report <caminho>                Exporta um relatório localizado em HTML (.html/.htm) ou Markdown para <caminho>\n\
      --profile-diff <perfil> [--json]         Avalia um perfil sem alterar o sistema (somente leitura)\n\
                                               Perfis: light-office | heavy-office | developer | gamer\n\
      --read-smart <caminho>                   Salva o inventário SMART/NVMe em JSON em <caminho>\n\n\
Sem opções, inicia a interface gráfica GPUI."
        ),
    }
}

/// Builds a [`ProfileDiffReport`] from a profile and an inspected [`SystemSettingsState`].
pub fn build_profile_diff_report(
    profile: ProfileKind,
    current: &SystemSettingsState,
) -> ProfileDiffReport {
    let recommendations = evaluate_profile(profile, current);
    let total_settings = recommendations.len();
    let (optimal, pending): (Vec<_>, Vec<_>) =
        recommendations.into_iter().partition(|r| r.already_optimal);
    ProfileDiffReport {
        profile,
        profile_slug: canonical_cli_slug(profile).to_string(),
        platform: current.platform,
        total_settings,
        pending_count: pending.len(),
        optimal_count: optimal.len(),
        pending,
        optimal,
    }
}

/// Executes headless CLI modes if CLI flags were provided.
///
/// Returns `None` when the caller should launch the GPUI window, or `Some(exit_code)`
/// when a headless command (or usage error) has finished executing.
pub fn run_cli<I, S>(args: I) -> Option<i32>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let cmd = match parse_cli_args(args) {
        Ok(CliCommand::Gui) => return None,
        Ok(cmd) => cmd,
        Err(err) => {
            eprintln!("error: {err}");
            return Some(2);
        }
    };

    match execute_command(cmd) {
        Ok(()) => Some(0),
        Err(err) => {
            eprintln!("{err:#}");
            Some(1)
        }
    }
}

fn execute_command(cmd: CliCommand) -> Result<()> {
    match cmd {
        CliCommand::Gui => Ok(()),
        CliCommand::Version => {
            println!(
                "HardwareForge {} ({})",
                CURRENT_VERSION,
                PlatformKind::current().label()
            );
            Ok(())
        }
        CliCommand::Help => {
            let locale = AppConfig::load().effective_locale();
            println!("{}", render_help(locale));
            Ok(())
        }
        CliCommand::ReadSmart { path } => write_smart_report_to_file(&path),
        CliCommand::Diagnose { .. } => {
            let report = collect_diagnostic_report();
            let json = serde_json::to_string_pretty(&report)?;
            println!("{json}");
            Ok(())
        }
        CliCommand::ExportReport { path } => {
            let locale = AppConfig::load().effective_locale();
            export_report_to_path(&path, locale)?;
            println!("{}", path.display());
            Ok(())
        }
        CliCommand::ProfileDiff { profile, json } => {
            let adapter = native_adapter();
            let current = adapter
                .read_system_state()
                .context("Failed to read current OS configuration state")?;
            let report = build_profile_diff_report(profile, &current);
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                let locale = AppConfig::load().effective_locale();
                print!("{}", format_profile_diff_human(&report, locale));
            }
            Ok(())
        }
    }
}

fn run_quick_diagnostic_benchmarks() -> Vec<TestResult> {
    let cancel = Arc::new(AtomicBool::new(false));
    let noop = |_: u8, _: &str| {};
    vec![
        run_cpu_stress(Duration::from_millis(600), &cancel, &noop),
        run_ram_integrity(16, &cancel, &noop),
        run_frame_pacing(&cancel, &noop),
    ]
}

fn collect_hardware_snapshot() -> HardwareSnapshot {
    let adapter = native_adapter();
    let extras = adapter.read_hardware_extras();
    let mut collector = TelemetryCollector::new(extras);
    collector.sample()
}

fn collect_diagnostic_report() -> DiagnosticReport {
    let hardware = collect_hardware_snapshot();
    let smart_disks = scan_disks_smart();
    let benchmarks = run_quick_diagnostic_benchmarks();
    DiagnosticReport {
        version: CURRENT_VERSION.to_string(),
        generated_at: Local::now().to_rfc3339(),
        platform: PlatformKind::current(),
        hardware,
        smart_disks,
        benchmarks,
    }
}

fn format_profile_diff_human(report: &ProfileDiffReport, locale: Locale) -> String {
    let mut out = String::new();
    let title = report.profile.title_for(locale);
    let header_summary = match locale {
        Locale::Es => format!(
            "Perfil: {title} ({}) · Plataforma: {}\nPendientes: {} / {} · Óptimos: {}\n",
            report.profile_slug,
            report.platform.label(),
            report.pending_count,
            report.total_settings,
            report.optimal_count
        ),
        Locale::En => format!(
            "Profile: {title} ({}) · Platform: {}\nPending: {} / {} · Optimal: {}\n",
            report.profile_slug,
            report.platform.label(),
            report.pending_count,
            report.total_settings,
            report.optimal_count
        ),
        Locale::PtBr => format!(
            "Perfil: {title} ({}) · Plataforma: {}\nPendentes: {} / {} · Ótimos: {}\n",
            report.profile_slug,
            report.platform.label(),
            report.pending_count,
            report.total_settings,
            report.optimal_count
        ),
    };
    out.push_str(&header_summary);

    if !report.pending.is_empty() {
        out.push('\n');
        for rec in &report.pending {
            out.push_str(&format!(
                "  [PENDING] {}: {} -> {} ({})\n",
                rec.key.title_for(locale),
                rec.current_value,
                rec.recommended_value,
                rec.impact.label_for(locale)
            ));
        }
    }

    if !report.optimal.is_empty() {
        out.push('\n');
        for rec in &report.optimal {
            out.push_str(&format!(
                "  [OK]      {}: {}\n",
                rec.key.title_for(locale),
                rec.current_value
            ));
        }
    }

    out
}

fn export_report_to_path(path: &Path, locale: Locale) -> Result<()> {
    let hw = collect_hardware_snapshot();
    let results_vec = run_quick_diagnostic_benchmarks();
    let results: HashMap<TestKind, TestResult> =
        results_vec.into_iter().map(|r| (r.kind, r)).collect();

    let is_html = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"));

    let content = if is_html {
        render_html_report(&hw, &results, locale)
    } else {
        render_markdown_report(&hw, &results, locale)
    };

    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create directory {}", parent.display()))?;
    }

    fs::write(path, content)
        .with_context(|| format!("Failed to write report to {}", path.display()))?;
    Ok(())
}

fn render_markdown_report(
    snap: &HardwareSnapshot,
    results: &HashMap<TestKind, TestResult>,
    locale: Locale,
) -> String {
    let c = i18n::copy(locale);
    let mut md = String::new();
    md.push_str(&format!("# {}\n\n", c.report_title));
    md.push_str(&format!(
        "- **{}**: {}\n",
        c.report_date,
        Local::now().format("%Y-%m-%d %H:%M:%S")
    ));
    md.push_str(&format!("- **{}**: {}\n", c.report_host, snap.hostname));
    md.push_str(&format!(
        "- **{}**: {} {}\n",
        c.report_system, snap.os_name, snap.os_version
    ));
    md.push_str(&format!(
        "- **CPU**: {} ({} {} / {} {} · {} MHz)\n",
        snap.cpu_brand,
        snap.physical_cores,
        c.dash_cores_physical,
        snap.logical_cores,
        c.dash_cores_logical,
        snap.cpu_frequency_mhz
    ));
    md.push_str(&format!(
        "- **RAM**: {:.1} GB {} ({:.1} GB {} · {})\n",
        snap.ram_total_gb,
        c.report_ram_total,
        snap.ram_used_gb,
        c.report_ram_in_use,
        snap.extras.ram_details
    ));
    md.push_str(&format!("- **GPU**: {}\n", snap.extras.gpu_summary));
    md.push_str(&format!(
        "- **{}**: {}\n",
        c.report_storage, snap.extras.disk_health_summary
    ));
    md.push_str(&format!(
        "- **{}**: {}\n",
        c.dash_row_power, snap.extras.battery_summary
    ));
    md.push_str(&format!(
        "- **Health Score**: {}/100 ({})\n\n",
        snap.health_score,
        snap.health_status.label_for(locale)
    ));

    md.push_str(&format!("## {}\n\n", c.report_tests_heading));
    if results.is_empty() {
        md.push_str(&format!("_{}_\n", c.report_no_tests));
    } else {
        md.push_str(&format!(
            "| {} | {} | {} | {} | {} |\n",
            c.report_col_test,
            c.report_col_status,
            c.report_col_metric,
            c.report_col_detail,
            c.report_col_duration
        ));
        md.push_str("|---|---|---|---|---|\n");
        for kind in TestKind::ALL {
            if let Some(r) = results.get(&kind) {
                md.push_str(&format!(
                    "| {} | {} | `{}` | {} | {} ms |\n",
                    kind.title_for(locale),
                    r.status.label_for(locale),
                    r.primary_metric,
                    r.details,
                    r.duration_ms
                ));
            }
        }
    }
    md
}

fn render_html_report(
    snap: &HardwareSnapshot,
    results: &HashMap<TestKind, TestResult>,
    locale: Locale,
) -> String {
    let c = i18n::copy(locale);
    let date_str = Local::now().format("%Y-%m-%d %H:%M:%S");
    let lang_attr = locale.code();
    let title_esc = escape_html(c.report_title);
    let html_title_esc = escape_html(c.report_html_title);
    let gen_prefix = escape_html(c.report_generated_prefix);
    let print_hint = escape_html(c.report_print_hint);

    let mut html = format!(
        r#"<!DOCTYPE html>
<html lang="{lang_attr}">
<head>
<meta charset="utf-8"/>
<title>{title_esc}</title>
<style>
  body {{ font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif; background:#0d0f12; color:#f1f5f9; margin:0; padding:32px; }}
  .wrap {{ max-width:920px; margin:0 auto; }}
  h1 {{ margin:0 0 4px 0; font-size:24px; color:#22d3ee; }}
  .meta {{ color:#94a3b8; font-size:13px; margin-bottom:24px; }}
  .card {{ background:#151921; border:1px solid #252c38; border-radius:8px; padding:18px; margin-bottom:18px; }}
  h2 {{ margin:0 0 12px 0; font-size:15px; color:#f1f5f9; }}
  table {{ width:100%; border-collapse:collapse; font-size:13px; }}
  th, td {{ text-align:left; padding:8px 10px; border-bottom:1px solid #252c38; }}
  th {{ color:#94a3b8; font-weight:600; }}
  .badge {{ padding:2px 8px; border-radius:4px; font-size:11px; font-weight:700; }}
  .pass {{ background:#0d2b22; color:#10b981; }}
  .warn {{ background:#2e220b; color:#f59e0b; }}
  .fail {{ background:#2f1215; color:#ef4444; }}
  .score {{ font-size:28px; font-weight:700; color:#22d3ee; }}
  @media print {{ body {{ background:#fff; color:#111; }} .card {{ background:#fff; border-color:#ccc; }} }}
</style>
</head>
<body><div class="wrap">
<h1>{html_title_esc}</h1>
<div class="meta">{gen_prefix} {date_str} · {print_hint}</div>
<div class="card">
<h2>{} · Health Score: <span class="score">{}/100</span></h2>
<table>
  <tr><th>{}</th><td>{}</td><th>{}</th><td>{} {}</td></tr>
  <tr><th>{}</th><td>{} ({}P / {}L · {} MHz)</td><th>{}</th><td>{:.1} GB ({:.1} GB {} · {})</td></tr>
  <tr><th>GPU</th><td>{}</td><th>{}</th><td>{}</td></tr>
  <tr><th>{}</th><td>{}</td><th>{}</th><td>{}</td></tr>
</table>
</div>
<div class="card"><h2>{}</h2>"#,
        escape_html(c.report_summary_heading),
        snap.health_score,
        escape_html(c.report_host),
        escape_html(&snap.hostname),
        escape_html(c.report_system),
        escape_html(&snap.os_name),
        escape_html(&snap.os_version),
        escape_html(c.report_processor),
        escape_html(&snap.cpu_brand),
        snap.physical_cores,
        snap.logical_cores,
        snap.cpu_frequency_mhz,
        escape_html(c.report_ram),
        snap.ram_total_gb,
        snap.ram_used_gb,
        escape_html(c.report_ram_in_use),
        escape_html(&snap.extras.ram_details),
        escape_html(&snap.extras.gpu_summary),
        escape_html(c.report_storage),
        escape_html(&snap.extras.disk_health_summary),
        escape_html(c.dash_row_power),
        escape_html(&snap.extras.battery_summary),
        escape_html(c.dash_row_network_link),
        escape_html(&snap.extras.link_speed_summary),
        escape_html(c.tests_title),
    );

    if results.is_empty() {
        html.push_str(&format!(
            "<p style=\"color:#94a3b8\">{}</p>",
            escape_html(c.report_no_tests)
        ));
    } else {
        html.push_str(&format!(
            "<table><tr><th>{}</th><th>{}</th><th>{}</th><th>{}</th><th>{}</th></tr>",
            escape_html(c.report_col_test),
            escape_html(c.report_col_status),
            escape_html(c.report_col_metric),
            escape_html(c.report_col_diag),
            escape_html(c.report_col_duration),
        ));
        for kind in TestKind::ALL {
            if let Some(r) = results.get(&kind) {
                let cls = match r.status {
                    HealthStatus::Pass => "pass",
                    HealthStatus::Warn => "warn",
                    HealthStatus::Fail => "fail",
                };
                html.push_str(&format!(
                    "<tr><td>{}</td><td><span class=\"badge {cls}\">{}</span></td><td><code>{}</code></td><td>{}</td><td>{} ms</td></tr>",
                    escape_html(kind.title_for(locale)),
                    r.status.label_for(locale),
                    escape_html(&r.primary_metric),
                    escape_html(&r.why_verdict),
                    r.duration_ms
                ));
            }
        }
        html.push_str("</table>");
    }

    html.push_str("</div></div></body></html>");
    html
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_empty_and_macos_psn_launch_gui() {
        assert_eq!(parse_cli_args::<_, &str>([]), Ok(CliCommand::Gui));
        assert_eq!(parse_cli_args(["-psn_0_12345"]), Ok(CliCommand::Gui));
    }

    #[test]
    fn parse_version_and_help_flags() {
        assert_eq!(parse_cli_args(["--version"]), Ok(CliCommand::Version));
        assert_eq!(parse_cli_args(["-V"]), Ok(CliCommand::Version));
        assert_eq!(parse_cli_args(["--help"]), Ok(CliCommand::Help));
        assert_eq!(parse_cli_args(["-h"]), Ok(CliCommand::Help));
    }

    #[test]
    fn parse_read_smart_and_export_report() {
        assert_eq!(
            parse_cli_args(["--read-smart", "/tmp/smart.json"]),
            Ok(CliCommand::ReadSmart {
                path: PathBuf::from("/tmp/smart.json")
            })
        );
        assert!(parse_cli_args(["--read-smart"]).is_err());

        assert_eq!(
            parse_cli_args(["--export-report", "/tmp/out.html"]),
            Ok(CliCommand::ExportReport {
                path: PathBuf::from("/tmp/out.html")
            })
        );
        assert!(parse_cli_args(["--export-report"]).is_err());
        assert!(parse_cli_args(["--export-report", "--json"]).is_err());
    }

    #[test]
    fn parse_diagnose_with_and_without_json() {
        assert_eq!(
            parse_cli_args(["--diagnose"]),
            Ok(CliCommand::Diagnose { json: true })
        );
        assert_eq!(
            parse_cli_args(["--diagnose", "--json"]),
            Ok(CliCommand::Diagnose { json: true })
        );
        assert_eq!(
            parse_cli_args(["--json", "--diagnose"]),
            Ok(CliCommand::Diagnose { json: true })
        );
    }

    #[test]
    fn parse_profile_diff_variants_and_errors() {
        assert_eq!(
            parse_cli_args(["--profile-diff", "developer"]),
            Ok(CliCommand::ProfileDiff {
                profile: ProfileKind::Developer,
                json: false,
            })
        );
        assert_eq!(
            parse_cli_args(["--profile-diff", "gamer", "--json"]),
            Ok(CliCommand::ProfileDiff {
                profile: ProfileKind::Gamer,
                json: true,
            })
        );
        assert_eq!(
            parse_cli_args(["--json", "--profile-diff", "light-office"]),
            Ok(CliCommand::ProfileDiff {
                profile: ProfileKind::LightOffice,
                json: true,
            })
        );
        assert_eq!(
            parse_cli_args(["--profile-diff", "heavy-office"]),
            Ok(CliCommand::ProfileDiff {
                profile: ProfileKind::HeavyOffice,
                json: false,
            })
        );

        assert!(parse_cli_args(["--profile-diff"]).is_err());
        let err = parse_cli_args(["--profile-diff", "unknown-tier"]).unwrap_err();
        assert!(err.message.contains("unknown-tier"));
        assert!(parse_cli_args(["--unknown-flag"]).is_err());
        assert!(parse_cli_args(["--json"]).is_err());
    }

    #[test]
    fn resolve_profile_slug_supports_english_and_localized_slugs() {
        assert_eq!(
            resolve_profile_slug("light-office"),
            Some(ProfileKind::LightOffice)
        );
        assert_eq!(
            resolve_profile_slug("Light-Office"),
            Some(ProfileKind::LightOffice)
        );
        assert_eq!(
            resolve_profile_slug("oficina-liviano"),
            Some(ProfileKind::LightOffice)
        );
        assert_eq!(
            resolve_profile_slug("heavy-office"),
            Some(ProfileKind::HeavyOffice)
        );
        assert_eq!(
            resolve_profile_slug("oficina-pesado"),
            Some(ProfileKind::HeavyOffice)
        );
        assert_eq!(
            resolve_profile_slug("developer"),
            Some(ProfileKind::Developer)
        );
        assert_eq!(
            resolve_profile_slug("desarrollador"),
            Some(ProfileKind::Developer)
        );
        assert_eq!(resolve_profile_slug("GAMER"), Some(ProfileKind::Gamer));
        assert_eq!(resolve_profile_slug("bogus"), None);
    }

    #[test]
    fn render_help_covers_all_locales_and_flags() {
        for locale in Locale::ALL {
            let text = render_help(locale);
            assert!(text.contains("--help"));
            assert!(text.contains("--version"));
            assert!(text.contains("--diagnose"));
            assert!(text.contains("--export-report"));
            assert!(text.contains("--profile-diff"));
            assert!(text.contains("--read-smart"));
        }
    }

    #[test]
    fn build_profile_diff_report_partitions_pending_and_optimal() {
        let state = SystemSettingsState {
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

        let diff = build_profile_diff_report(ProfileKind::Developer, &state);
        assert_eq!(diff.profile, ProfileKind::Developer);
        assert_eq!(diff.profile_slug, "developer");
        assert_eq!(diff.pending_count + diff.optimal_count, diff.total_settings);
        assert!(diff.pending_count > 0);
        let serialized = serde_json::to_string(&diff).expect("serialize diff");
        let parsed: ProfileDiffReport = serde_json::from_str(&serialized).expect("roundtrip diff");
        assert_eq!(parsed.pending_count, diff.pending_count);
    }
}
