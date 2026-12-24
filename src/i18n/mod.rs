//! Compile-time internationalization (i18n) catalog for HardwareForge.
//!
//! Supports **Español (`es`)**, **English (`en`)**, and **Português do Brasil (`pt-BR`)**
//! with zero external locale files so standalone `.app` and `.exe` bundles can never
//! lose translations at runtime.

use serde::{Deserialize, Serialize};

/// Supported UI and report languages in HardwareForge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum Locale {
    #[default]
    #[serde(rename = "es")]
    Es,
    #[serde(rename = "en")]
    En,
    #[serde(rename = "pt-BR", alias = "pt_BR", alias = "pt")]
    PtBr,
}

impl Locale {
    /// All supported locales in display order.
    pub const ALL: [Locale; 3] = [Self::Es, Self::En, Self::PtBr];

    /// BCP-47 language tag (`"es"`, `"en"`, `"pt-BR"`).
    pub const fn code(self) -> &'static str {
        match self {
            Self::Es => "es",
            Self::En => "en",
            Self::PtBr => "pt-BR",
        }
    }

    /// Endonym shown in the language switcher.
    pub const fn native_name(self) -> &'static str {
        match self {
            Self::Es => "Español",
            Self::En => "English",
            Self::PtBr => "Português (BR)",
        }
    }

    /// Parses a BCP-47 or POSIX locale tag (e.g. `en_US.UTF-8`, `pt-BR`, `es_AR`)
    /// into a supported [`Locale`], returning `None` for unrecognized tags.
    pub fn from_tag(tag: &str) -> Option<Self> {
        let cleaned = tag
            .trim()
            .split(['.', '@'])
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if cleaned.is_empty() || cleaned == "c" || cleaned == "posix" {
            return None;
        }
        let primary = cleaned.split(['-', '_']).next().unwrap_or("");
        match primary {
            "es" => Some(Self::Es),
            "en" => Some(Self::En),
            "pt" => Some(Self::PtBr),
            _ => None,
        }
    }

    /// Detects the host OS UI language, falling back to [`Locale::Es`].
    pub fn detect_system() -> Self {
        #[cfg(target_os = "windows")]
        {
            if let Some(loc) = detect_windows_ui_locale() {
                return loc;
            }
        }
        for key in ["LC_ALL", "LC_MESSAGES", "LANG", "LANGUAGE"] {
            if let Ok(val) = std::env::var(key) {
                for candidate in val.split(':') {
                    if let Some(loc) = Self::from_tag(candidate) {
                        return loc;
                    }
                }
            }
        }
        Self::Es
    }
}

#[cfg(target_os = "windows")]
fn detect_windows_ui_locale() -> Option<Locale> {
    unsafe extern "system" {
        fn GetUserDefaultUILanguage() -> u16;
    }
    // Primary language ID is in the low 10 bits of LANGID.
    let lang_id = unsafe { GetUserDefaultUILanguage() };
    let primary = lang_id & 0x03FF;
    match primary {
        0x09 => Some(Locale::En),   // LANG_ENGLISH
        0x0A => Some(Locale::Es),   // LANG_SPANISH
        0x16 => Some(Locale::PtBr), // LANG_PORTUGUESE
        _ => None,
    }
}

macro_rules! define_copy {
    (
        $( $field:ident : { es: $es:expr, en: $en:expr, pt: $pt:expr } ),+ $(,)?
    ) => {
        /// Compile-time exhaustive translation catalog for a single [`Locale`].
        #[derive(Debug, Clone, Copy)]
        pub struct Copy {
            $( pub $field: &'static str, )+
        }

        const ES_COPY: Copy = Copy {
            $( $field: $es, )+
        };

        const EN_COPY: Copy = Copy {
            $( $field: $en, )+
        };

        const PT_BR_COPY: Copy = Copy {
            $( $field: $pt, )+
        };

        impl Copy {
            /// Returns the static translation catalog for `locale`.
            pub const fn for_locale(locale: Locale) -> &'static Self {
                match locale {
                    Locale::Es => &ES_COPY,
                    Locale::En => &EN_COPY,
                    Locale::PtBr => &PT_BR_COPY,
                }
            }

            /// Returns every `(key_name, translated_value)` pair in this catalog.
            pub fn all_entries(&self) -> Vec<(&'static str, &'static str)> {
                vec![
                    $( (stringify!($field), self.$field), )+
                ]
            }
        }
    };
}

/// Convenience helper returning the static [`struct@Copy`] catalog for `locale`.
pub const fn copy(locale: Locale) -> &'static Copy {
    Copy::for_locale(locale)
}

define_copy! {
    // ── App / Menu ──────────────────────────────────────────────────────────
    menu_quit: {
        es: "Salir de HardwareForge",
        en: "Quit HardwareForge",
        pt: "Sair do HardwareForge"
    },
    na_short: {
        es: "N/D",
        en: "N/A",
        pt: "N/D"
    },
    btn_close_esc: {
        es: "Cerrar (Esc)",
        en: "Close (Esc)",
        pt: "Fechar (Esc)"
    },

    // ── Navigation Rail ─────────────────────────────────────────────────────
    nav_dashboard: {
        es: "Telemetría",
        en: "Telemetry",
        pt: "Telemetria"
    },
    nav_disk_health: {
        es: "Salud de Discos",
        en: "Disk Health",
        pt: "Saúde dos Discos"
    },
    nav_tests: {
        es: "Tests de Hardware",
        en: "Hardware Tests",
        pt: "Testes de Hardware"
    },
    nav_profiles: {
        es: "Perfiles y Optimización",
        en: "Profiles & Optimization",
        pt: "Perfis e Otimização"
    },
    nav_maintenance: {
        es: "Mantenimiento",
        en: "Maintenance",
        pt: "Manutenção"
    },
    nav_snapshots: {
        es: "Snapshots y Rollback",
        en: "Snapshots & Rollback",
        pt: "Snapshots e Rollback"
    },
    nav_settings: {
        es: "Configuración",
        en: "Settings",
        pt: "Configurações"
    },
    rail_health_header: {
        es: "SALUD DEL EQUIPO",
        en: "SYSTEM HEALTH",
        pt: "SAÚDE DO SISTEMA"
    },
    rail_initializing_sensors: {
        es: "Inicializando sensores...",
        en: "Initializing sensors...",
        pt: "Inicializando sensores..."
    },
    rail_selected_profile: {
        es: "PERFIL SELECCIONADO",
        en: "ACTIVE PROFILE",
        pt: "PERFIL ATIVO"
    },

    // ── Health Status Badges ────────────────────────────────────────────────
    health_pass: {
        es: "ÓPTIMO",
        en: "OPTIMAL",
        pt: "ÓTIMO"
    },
    health_warn: {
        es: "ATENCIÓN",
        en: "WARNING",
        pt: "ATENÇÃO"
    },
    health_fail: {
        es: "CRÍTICO",
        en: "CRITICAL",
        pt: "CRÍTICO"
    },

    // ── Dashboard (Telemetry) ───────────────────────────────────────────────
    dash_loading: {
        es: "Leyendo telemetría de hardware...",
        en: "Reading hardware telemetry...",
        pt: "Lendo telemetria de hardware..."
    },
    dash_cores_physical: {
        es: "físicos",
        en: "physical",
        pt: "físicos"
    },
    dash_cores_logical: {
        es: "lógicos",
        en: "logical",
        pt: "lógicos"
    },
    dash_threads_unit: {
        es: "hilos",
        en: "threads",
        pt: "threads"
    },
    dash_max_temp: {
        es: "Temperatura máx.:",
        en: "Max temp:",
        pt: "Temp. máx.:"
    },
    dash_cpu_card: {
        es: "Procesador (CPU)",
        en: "Processor (CPU)",
        pt: "Processador (CPU)"
    },
    dash_ram_card: {
        es: "Memoria (RAM)",
        en: "Memory (RAM)",
        pt: "Memória (RAM)"
    },
    dash_gpu_card: {
        es: "Gráficos (GPU)",
        en: "Graphics (GPU)",
        pt: "Gráficos (GPU)"
    },
    dash_view_detail: {
        es: "Ver detalle →",
        en: "View details →",
        pt: "Ver detalhes →"
    },
    dash_subsystems_title: {
        es: "Subsistemas e Inventario",
        en: "Subsystems & Inventory",
        pt: "Subsistemas e Inventário"
    },
    dash_row_gpu: {
        es: "GPU / Gráficos",
        en: "GPU / Graphics",
        pt: "GPU / Gráficos"
    },
    dash_row_power: {
        es: "Energía / Batería",
        en: "Power / Battery",
        pt: "Energia / Bateria"
    },
    dash_row_storage_health: {
        es: "Salud de Almacenamiento",
        en: "Storage Health",
        pt: "Saúde do Armazenamento"
    },
    dash_row_network_link: {
        es: "Enlace de Red",
        en: "Network Link",
        pt: "Link de Rede"
    },
    dash_row_quick_diag: {
        es: "Diagnóstico rápido",
        en: "Quick Diagnostics",
        pt: "Diagnóstico Rápido"
    },
    dash_storage_net_title: {
        es: "Almacenamiento y Red",
        en: "Storage & Network",
        pt: "Armazenamento e Rede"
    },
    dash_gb_free: {
        es: "GB libres",
        en: "GB free",
        pt: "GB livres"
    },
    dash_bottlenecks_title: {
        es: "Cuellos de botella — Top 8 Procesos",
        en: "Bottlenecks — Top 8 Processes",
        pt: "Gargalos — Top 8 Processos"
    },
    dash_sort_ram: {
        es: "Por RAM",
        en: "By RAM",
        pt: "Por RAM"
    },
    dash_sort_cpu: {
        es: "Por CPU",
        en: "By CPU",
        pt: "Por CPU"
    },
    dash_high_usage: {
        es: "Alto consumo",
        en: "High usage",
        pt: "Alto uso"
    },
    dash_protected: {
        es: "Protegido",
        en: "Protected",
        pt: "Protegido"
    },
    dash_btn_confirm: {
        es: "Confirmar",
        en: "Confirm",
        pt: "Confirmar"
    },
    dash_btn_close_proc: {
        es: "Cerrar",
        en: "End",
        pt: "Encerrar"
    },
    dash_back_telemetry: {
        es: "← Volver a Telemetría",
        en: "← Back to Telemetry",
        pt: "← Voltar à Telemetria"
    },
    dash_sensor_title: {
        es: "Temperatura en vivo de CPU y RAM no detectada",
        en: "Live CPU & RAM temperature not detected",
        pt: "Temperatura ao vivo de CPU e RAM não detectada"
    },
    dash_sensor_dismiss: {
        es: "Omitir",
        en: "Dismiss",
        pt: "Ignorar"
    },
    dash_sensor_launching: {
        es: "Iniciando...",
        en: "Launching...",
        pt: "Iniciando..."
    },
    dash_sensor_installing: {
        es: "Instalando con winget...",
        en: "Installing via winget...",
        pt: "Instalando via winget..."
    },
    dash_detail_cores_row: {
        es: "Núcleos físicos / Hilos lógicos",
        en: "Physical cores / Logical threads",
        pt: "Núcleos físicos / Threads lógicos"
    },
    dash_detail_freq_row: {
        es: "Frecuencia base/actual",
        en: "Base/current frequency",
        pt: "Frequência base/atual"
    },
    dash_detail_cpu_temp_row: {
        es: "Temperatura CPU",
        en: "CPU Temperature",
        pt: "Temperatura da CPU"
    },
    dash_detail_thread_prefix: {
        es: "Hilo",
        en: "Thread",
        pt: "Thread"
    },
    dash_detail_per_thread: {
        es: "Carga en vivo por hilo",
        en: "Live per-thread load",
        pt: "Carga ao vivo por thread"
    },
    dash_detail_top_cpu: {
        es: "Top procesos por CPU",
        en: "Top processes by CPU",
        pt: "Top processos por CPU"
    },
    dash_detail_sys_mem: {
        es: "Memoria del sistema",
        en: "System memory",
        pt: "Memória do sistema"
    },
    dash_detail_avail_swap: {
        es: "Disponible / Swap en uso",
        en: "Available / Swap in use",
        pt: "Disponível / Swap em uso"
    },
    dash_detail_ram_temp_row: {
        es: "Temperatura RAM",
        en: "RAM Temperature",
        pt: "Temperatura da RAM"
    },
    dash_detail_dimms_title: {
        es: "Módulos físicos instalados",
        en: "Installed physical modules",
        pt: "Módulos físicos instalados"
    },
    dash_detail_top_ram: {
        es: "Top procesos por memoria RAM",
        en: "Top processes by RAM",
        pt: "Top processos por memória RAM"
    },
    dash_detail_gpu_live: {
        es: "Telemetría en vivo de GPU",
        en: "Live GPU Telemetry",
        pt: "Telemetria ao vivo da GPU"
    },
    dash_detail_gpu_unavailable: {
        es: "No hay telemetría GPU detallada disponible.",
        en: "Detailed GPU telemetry is not available.",
        pt: "Telemetria detalhada da GPU não disponível."
    },
    dash_detail_gpu_clocks: {
        es: "Reloj GPU (Core) / Reloj VRAM",
        en: "GPU Clock (Core) / VRAM Clock",
        pt: "Clock GPU (Core) / Clock VRAM"
    },
    dash_detail_gpu_power: {
        es: "Consumo energético",
        en: "Power draw",
        pt: "Consumo de energia"
    },
    dash_detail_gpu_fans: {
        es: "Ventiladores / Enlace PCIe",
        en: "Fans / PCIe Link",
        pt: "Ventoinhas / Link PCIe"
    },

    // ── Disk Health (SMART / NVMe) ──────────────────────────────────────────
    disks_title: {
        es: "Salud de Discos (SMART / NVMe)",
        en: "Disk Health (SMART / NVMe)",
        pt: "Saúde dos Discos (SMART / NVMe)"
    },
    disks_subtitle: {
        es: "Diagnóstico directo por IOCTL nativo NVMe/ATA: vida útil %, TBW, temperatura, horas encendido y tabla SMART completa.",
        en: "Direct native NVMe/ATA IOCTL diagnostics: health %, TBW, temperature, power-on hours, and full SMART attribute table.",
        pt: "Diagnóstico direto via IOCTL nativo NVMe/ATA: vida útil %, TBW, temperatura, horas ligado e tabela SMART completa."
    },
    disks_btn_refresh: {
        es: "Refrescar",
        en: "Refresh",
        pt: "Atualizar"
    },
    disks_btn_scanning: {
        es: "Escaneando...",
        en: "Scanning...",
        pt: "Escaneando..."
    },
    disks_btn_reading_smart: {
        es: "Leyendo SMART...",
        en: "Reading SMART...",
        pt: "Lendo SMART..."
    },
    disks_btn_read_ata: {
        es: "Leer umbrales ATA (Admin)",
        en: "Read ATA thresholds (Admin)",
        pt: "Ler limites ATA (Admin)"
    },
    disks_btn_read_full: {
        es: "Leer SMART completo (Admin)",
        en: "Read full SMART (Admin)",
        pt: "Ler SMART completo (Admin)"
    },
    disks_scanning_msg: {
        es: "Escaneando discos físicos y sensores SMART...",
        en: "Scanning physical drives and SMART sensors...",
        pt: "Escaneando discos físicos e sensores SMART..."
    },
    disks_empty_msg: {
        es: "No se detectaron discos físicos. Probá presionar 'Refrescar'.",
        en: "No physical drives detected. Try clicking 'Refresh'.",
        pt: "Nenhum disco físico detectado. Tente clicar em 'Atualizar'."
    },
    disks_disk_prefix: {
        es: "Disco",
        en: "Disk",
        pt: "Disco"
    },
    disks_health_status: {
        es: "ESTADO DE SALUD",
        en: "HEALTH STATUS",
        pt: "ESTADO DE SAÚDE"
    },
    disks_temp_label: {
        es: "TEMPERATURA",
        en: "TEMPERATURE",
        pt: "TEMPERATURA"
    },
    disks_smart_verified: {
        es: "SMART crudo verificado",
        en: "Raw SMART verified",
        pt: "SMART bruto verificado"
    },
    disks_basic_view: {
        es: "Solo vista básica",
        en: "Basic view only",
        pt: "Apenas visão básica"
    },
    disks_no_moving_parts: {
        es: "Sin partes móviles",
        en: "No moving parts",
        pt: "Sem partes móveis"
    },
    disks_row_drives: {
        es: "Unidades / Índice",
        en: "Drives / Index",
        pt: "Unidades / Índice"
    },
    disks_row_interface: {
        es: "Interfaz / Tipo",
        en: "Interface / Type",
        pt: "Interface / Tipo"
    },
    disks_row_firmware: {
        es: "Firmware / Serie",
        en: "Firmware / Serial",
        pt: "Firmware / Série"
    },
    disks_row_power_on: {
        es: "Horas encendido / Ciclos",
        en: "Power-On Hours / Cycles",
        pt: "Horas ligado / Ciclos"
    },
    disks_row_tbw: {
        es: "Total Leído / Escrito (TBW)",
        en: "Total Read / Written (TBW)",
        pt: "Total Lido / Gravado (TBW)"
    },
    disks_row_wear: {
        es: "Desgaste / Repuestos / Errores",
        en: "Wear / Spare / Errors",
        pt: "Desgaste / Reserva / Erros"
    },
    disks_attrs_title: {
        es: "Atributos SMART / NVMe",
        en: "SMART / NVMe Attributes",
        pt: "Atributos SMART / NVMe"
    },
    disks_entries: {
        es: "entradas",
        en: "entries",
        pt: "entradas"
    },
    disks_col_attr: {
        es: "ATRIBUTO SMART / NVME",
        en: "SMART / NVME ATTRIBUTE",
        pt: "ATRIBUTO SMART / NVME"
    },
    disks_col_current: {
        es: "ACTUAL",
        en: "CURRENT",
        pt: "ATUAL"
    },
    disks_col_worst: {
        es: "PEOR",
        en: "WORST",
        pt: "PIOR"
    },
    disks_col_threshold: {
        es: "UMBRAL",
        en: "THRESH",
        pt: "LIMITE"
    },
    disks_col_raw_hex: {
        es: "HEX CRUDO",
        en: "RAW HEX",
        pt: "HEX BRUTO"
    },
    disks_col_value: {
        es: "VALOR",
        en: "VALUE",
        pt: "VALOR"
    },
    disks_uac_hint: {
        es: "Windows requiere privilegios de administrador para leer las tablas crudas NVMe / SMART (igual que CrystalDiskInfo). Hacé clic en \"Leer SMART completo (Admin)\" arriba para obtener temperatura, vida útil %, TBW, horas de encendido y todos los atributos.",
        en: "Windows requires administrator privileges to read raw NVMe / SMART tables (just like CrystalDiskInfo). Click \"Read full SMART (Admin)\" above for temperature, health %, TBW, power-on hours, and all attributes.",
        pt: "O Windows exige privilégios de administrador para ler tabelas brutas NVMe / SMART (assim como o CrystalDiskInfo). Clique em \"Ler SMART completo (Admin)\" acima para obter temperatura, vida útil %, TBW, horas ligado e todos os atributos."
    },
    disks_no_attrs: {
        es: "No se recibieron atributos SMART detallados para este volumen.",
        en: "No detailed SMART attributes were returned for this drive.",
        pt: "Nenhum atributo SMART detalhado foi retornado para este volume."
    },

    // ── Tests View ──────────────────────────────────────────────────────────
    tests_title: {
        es: "Pruebas Activas de Hardware",
        en: "Active Hardware Tests",
        pt: "Testes Ativos de Hardware"
    },
    tests_subtitle: {
        es: "Verifica estabilidad real de CPU, RAM, Disco, Red y Temporizador sin bloquear la ventana.",
        en: "Verifies real CPU, RAM, Disk, Network, GPU, and Timer stability without freezing the UI.",
        pt: "Verifica estabilidade real de CPU, RAM, Disco, Rede, GPU e Temporizador sem travar a interface."
    },
    tests_btn_cancel: {
        es: "Cancelar",
        en: "Cancel",
        pt: "Cancelar"
    },
    tests_btn_export_md: {
        es: "Exportar .md",
        en: "Export .md",
        pt: "Exportar .md"
    },
    tests_btn_export_html: {
        es: "Reporte HTML/PDF",
        en: "HTML/PDF Report",
        pt: "Relatório HTML/PDF"
    },
    tests_btn_run_suite: {
        es: "Ejecutar suite completa",
        en: "Run full suite",
        pt: "Executar suíte completa"
    },
    tests_btn_running_suite: {
        es: "Ejecutando suite...",
        en: "Running suite...",
        pt: "Executando suíte..."
    },
    tests_btn_run: {
        es: "Ejecutar",
        en: "Run",
        pt: "Executar"
    },
    tests_btn_running: {
        es: "Probando...",
        en: "Testing...",
        pt: "Testando..."
    },
    tests_btn_detail: {
        es: "Ver detalle",
        en: "Details",
        pt: "Detalhes"
    },
    tests_btn_hide: {
        es: "Ocultar",
        en: "Hide",
        pt: "Ocultar"
    },
    tests_what_tested: {
        es: "QUÉ SE PROBÓ",
        en: "WHAT WAS TESTED",
        pt: "O QUE FOI TESTADO"
    },
    tests_why_verdict: {
        es: "POR QUÉ DIO",
        en: "WHY IT RESULTED",
        pt: "POR QUE DEU"
    },
    tests_suggested_action: {
        es: "ACCIÓN RECOMENDADA",
        en: "RECOMMENDED ACTION",
        pt: "AÇÃO RECOMENDADA"
    },
    tests_recent_history: {
        es: "HISTORIAL RECIENTE (ÚLTIMAS 5 CORRIDAS)",
        en: "RECENT HISTORY (LAST 5 RUNS)",
        pt: "HISTÓRICO RECENTE (ÚLTIMAS 5 EXECUÇÕES)"
    },
    tests_burnin_curve: {
        es: "Curva Térmica y Carga en Vivo (Burn-in 30 s)",
        en: "Live Thermal & Load Curve (30 s Burn-in)",
        pt: "Curva Térmica e Carga ao Vivo (Burn-in 30 s)"
    },
    tests_heavy_title: {
        es: "Suite Pesada Opcional — Workstation Power Benchmark",
        en: "Optional Heavy Suite — Workstation Power Benchmark",
        pt: "Suíte Pesada Opcional — Workstation Power Benchmark"
    },
    tests_heavy_subtitle: {
        es: "Prueba intensiva de CPU Single/Multi-Core (FP64), Inferencia IA (GEMM FP32 + INT8), Raytracing 3D (960x540) y Simulación de Compilación.",
        en: "Intensive Single/Multi-Core CPU (FP64), AI Inference (GEMM FP32 + INT8), 3D Raytracing (960x540), and Compilation Simulation.",
        pt: "Teste intensivo de CPU Single/Multi-Core (FP64), Inferência IA (GEMM FP32 + INT8), Raytracing 3D (960x540) e Simulação de Compilação."
    },
    tests_heavy_btn: {
        es: "Ejecutar Suite Pesada",
        en: "Run Heavy Suite",
        pt: "Executar Suíte Pesada"
    },
    tests_heavy_running: {
        es: "Ejecutando carga intensa...",
        en: "Running heavy load...",
        pt: "Executando carga intensa..."
    },
    tests_dns_title: {
        es: "Benchmark Inteligente de DNS",
        en: "Smart DNS Benchmark",
        pt: "Benchmark Inteligente de DNS"
    },
    tests_dns_subtitle: {
        es: "Compara Cloudflare, Google, Quad9, AdGuard y OpenDNS desde tu red y aplica el más rápido con backup automático.",
        en: "Compares Cloudflare, Google, Quad9, AdGuard, and OpenDNS from your network and applies the fastest with automatic backup.",
        pt: "Compara Cloudflare, Google, Quad9, AdGuard e OpenDNS na sua rede e aplica o mais rápido com backup automático."
    },
    tests_dns_btn: {
        es: "Medir DNS más rápido",
        en: "Benchmark fastest DNS",
        pt: "Medir DNS mais rápido"
    },
    tests_dns_running: {
        es: "Midiendo DNS...",
        en: "Measuring DNS...",
        pt: "Medindo DNS..."
    },
    tests_dns_apply_winner: {
        es: "Aplicar ganador",
        en: "Apply winner",
        pt: "Aplicar vencedor"
    },
    tests_dns_apply: {
        es: "Aplicar",
        en: "Apply",
        pt: "Aplicar"
    },
    tests_dns_no_response: {
        es: "Sin respuesta",
        en: "No response",
        pt: "Sem resposta"
    },
    tests_periph_title: {
        es: "Test Interactivo de Periféricos (Mouse, Teclado, Monitor y Audio)",
        en: "Interactive Peripherals Test (Mouse, Keyboard, Monitor & Audio)",
        pt: "Teste Interativo de Periféricos (Mouse, Teclado, Monitor e Áudio)"
    },
    tests_periph_mouse_hint: {
        es: "Mové el mouse en círculos dentro de este recuadro.",
        en: "Move the mouse in circles inside this box.",
        pt: "Mova o mouse em círculos dentro deste quadro."
    },
    tests_periph_peak: {
        es: "pico",
        en: "peak",
        pt: "pico"
    },
    tests_periph_kb_title: {
        es: "Teclado (detector de teclas)",
        en: "Keyboard (key detector)",
        pt: "Teclado (detector de teclas)"
    },
    tests_periph_kb_hint: {
        es: "Hacé clic en esta zona y presioná teclas para verificar respuesta...",
        en: "Click here and press keys to verify response...",
        pt: "Clique nesta área e pressione teclas para verificar a resposta..."
    },
    tests_periph_audio_left: {
        es: "Audio: Canal Izquierdo",
        en: "Audio: Left Channel",
        pt: "Áudio: Canal Esquerdo"
    },
    tests_periph_audio_right: {
        es: "Audio: Canal Derecho",
        en: "Audio: Right Channel",
        pt: "Áudio: Canal Direito"
    },
    tests_periph_audio_both: {
        es: "Audio: Estéreo",
        en: "Audio: Stereo",
        pt: "Áudio: Estéreo"
    },
    tests_periph_dead_pixel: {
        es: "Monitor: Test de Píxeles Muertos",
        en: "Monitor: Dead Pixel Test",
        pt: "Monitor: Teste de Pixels Mortos"
    },
    dead_pixel_black: {
        es: "Negro (1/5) — clic o Espacio para siguiente · Esc para salir",
        en: "Black (1/5) — click or Space for next · Esc to exit",
        pt: "Preto (1/5) — clique ou Espaço para próximo · Esc para sair"
    },
    dead_pixel_white: {
        es: "Blanco (2/5) — clic o Espacio para siguiente · Esc para salir",
        en: "White (2/5) — click or Space for next · Esc to exit",
        pt: "Branco (2/5) — clique ou Espaço para próximo · Esc para sair"
    },
    dead_pixel_red: {
        es: "Rojo (3/5) — clic o Espacio para siguiente · Esc para salir",
        en: "Red (3/5) — click or Space for next · Esc to exit",
        pt: "Vermelho (3/5) — clique ou Espaço para próximo · Esc para sair"
    },
    dead_pixel_green: {
        es: "Verde (4/5) — clic o Espacio para siguiente · Esc para salir",
        en: "Green (4/5) — click or Space for next · Esc to exit",
        pt: "Verde (4/5) — clique ou Espaço para próximo · Esc para sair"
    },
    dead_pixel_blue: {
        es: "Azul (5/5) — clic o Esc para salir",
        en: "Blue (5/5) — click or Esc to exit",
        pt: "Azul (5/5) — clique ou Esc para sair"
    },

    // ── Profiles View ───────────────────────────────────────────────────────
    profiles_title: {
        es: "Perfiles y Recomendaciones",
        en: "Profiles & Recommendations",
        pt: "Perfis e Recomendações"
    },
    profiles_subtitle: {
        es: "Elegí el perfil de uso, revisá las diferencias reales y aplicá con backup automático.",
        en: "Choose your workload profile, review real OS diffs, and apply with automatic backup.",
        pt: "Escolha o perfil de uso, revise as diferenças reais e aplique com backup automático."
    },
    profiles_loading_sub: {
        es: "Leyendo configuración actual del sistema...",
        en: "Reading current system configuration...",
        pt: "Lendo configuração atual do sistema..."
    },
    profiles_active_badge: {
        es: "ACTIVO",
        en: "ACTIVE",
        pt: "ATIVO"
    },
    profiles_export_json: {
        es: "Exportar perfil .json",
        en: "Export profile .json",
        pt: "Exportar perfil .json"
    },
    profiles_import_json: {
        es: "Importar perfil .json",
        en: "Import profile .json",
        pt: "Importar perfil .json"
    },
    profiles_restore_point_btn: {
        es: "Punto de Restauración",
        en: "Restore Point",
        pt: "Ponto de Restauração"
    },
    profiles_creating_backup: {
        es: "Creando respaldo...",
        en: "Creating backup...",
        pt: "Criando backup..."
    },
    profiles_reading: {
        es: "Leyendo...",
        en: "Reading...",
        pt: "Lendo..."
    },
    profiles_applying: {
        es: "Aplicando...",
        en: "Applying...",
        pt: "Aplicando..."
    },
    profiles_all_optimal: {
        es: "Todo óptimo",
        en: "All optimal",
        pt: "Tudo ótimo"
    },
    profiles_apply_prefix: {
        es: "Aplicar",
        en: "Apply",
        pt: "Aplicar"
    },
    profiles_apply_suffix: {
        es: "cambios (con backup)",
        en: "changes (with backup)",
        pt: "alterações (com backup)"
    },
    profiles_analyzing: {
        es: "Analizando configuración actual del sistema en segundo plano...",
        en: "Analyzing current system configuration in the background...",
        pt: "Analisando a configuração atual do sistema em segundo plano..."
    },
    profiles_read_error: {
        es: "No se pudo leer el estado actual del sistema.",
        en: "Could not read current system state.",
        pt: "Não foi possível ler o estado atual do sistema."
    },
    profiles_unsupported: {
        es: "No soportado por este adaptador",
        en: "Not supported on this OS",
        pt: "Não suportado neste sistema"
    },
    profiles_btn_change: {
        es: "Cambiar",
        en: "Change",
        pt: "Alterar"
    },
    profiles_cmd_preview_title: {
        es: "Vista previa de comandos exactos a ejecutar",
        en: "Exact command preview before execution",
        pt: "Prévia dos comandos exatos a executar"
    },
    profiles_cmd_needs_admin: {
        es: "Pedirá autorización Admin / UAC (1 sola vez)",
        en: "Will prompt for Admin / UAC authorization (once)",
        pt: "Solicitará autorização Admin / UAC (uma única vez)"
    },
    profiles_cmd_no_admin: {
        es: "Sin privilegios de administrador",
        en: "No administrator privileges required",
        pt: "Sem privilégios de administrador"
    },
    profiles_cmd_empty: {
        es: "Tu sistema ya cumple con las recomendaciones seleccionadas para este perfil.",
        en: "Your system already matches all selected recommendations for this profile.",
        pt: "Seu sistema já atende a todas as recomendações selecionadas para este perfil."
    },

    // ── Maintenance View ────────────────────────────────────────────────────
    maint_title: {
        es: "Mantenimiento y Arranque",
        en: "Maintenance & Startup",
        pt: "Manutenção e Inicialização"
    },
    maint_subtitle: {
        es: "Auditá programas de inicio de forma reversible y liberá archivos temporales seguros (sin tocar archivos personales).",
        en: "Audit startup apps reversibly and clean safe temporary caches without touching personal files.",
        pt: "Audite programas de inicialização de forma reversível e limpe arquivos temporários seguros (sem tocar arquivos pessoais)."
    },
    maint_btn_rescan: {
        es: "Re-escanear",
        en: "Rescan",
        pt: "Reescanear"
    },
    maint_repair_title: {
        es: "Reparación y Respaldo del Sistema (1 clic)",
        en: "1-Click System Repair & Backup",
        pt: "Reparo e Backup do Sistema (1 clique)"
    },
    maint_repair_subtitle: {
        es: "Herramientas nativas del SO (DISM/SFC, pila de red, caché Windows Update y Punto de Restauración).",
        en: "Native OS tools (DISM/SFC, network stack, Windows Update cache, and Restore Point).",
        pt: "Ferramentas nativas do SO (DISM/SFC, pilha de rede, cache do Windows Update e Ponto de Restauração)."
    },
    maint_only_windows: {
        es: "Solo Windows",
        en: "Windows only",
        pt: "Somente Windows"
    },
    maint_running: {
        es: "Ejecutando...",
        en: "Running...",
        pt: "Executando..."
    },
    maint_temp_title: {
        es: "Limpieza segura de temporales",
        en: "Safe Temporary File Cleaner",
        pt: "Limpeza Segura de Temporários"
    },
    maint_temp_scanning: {
        es: "Escaneando cachés temporales...",
        en: "Scanning temporary caches...",
        pt: "Escaneando caches temporários..."
    },
    maint_temp_empty: {
        es: "No se encontraron carpetas temporales escaneables.",
        en: "No scannable temporary folders found.",
        pt: "Nenhuma pasta temporária escaneável encontrada."
    },
    maint_files_unit: {
        es: "archivos",
        en: "files",
        pt: "arquivos"
    },
    maint_btn_clean: {
        es: "Limpiar",
        en: "Clean",
        pt: "Limpar"
    },
    maint_startup_title: {
        es: "Programas al inicio (Startup Apps — reversible)",
        en: "Startup Applications (reversible)",
        pt: "Programas na Inicialização (reversível)"
    },
    maint_startup_scanning: {
        es: "Auditando programas de inicio...",
        en: "Auditing startup applications...",
        pt: "Auditando programas de inicialização..."
    },
    maint_startup_empty: {
        es: "No se detectaron entradas de inicio de usuario.",
        en: "No user startup entries detected.",
        pt: "Nenhuma entrada de inicialização de usuário detectada."
    },
    maint_btn_disable: {
        es: "Desactivar",
        en: "Disable",
        pt: "Desativar"
    },
    maint_btn_enable: {
        es: "Reactivar",
        en: "Re-enable",
        pt: "Reativar"
    },

    // ── Snapshots View ──────────────────────────────────────────────────────
    snaps_title: {
        es: "Snapshots y Rollback",
        en: "Snapshots & Rollback",
        pt: "Snapshots e Rollback"
    },
    snaps_subtitle: {
        es: "Guardá puntos de restauración antes de optimizar para volver exactamente al estado anterior con 1 clic.",
        en: "Save restore points before optimizing so you can revert to the exact previous state in 1 click.",
        pt: "Salve pontos de restauração antes de otimizar para voltar exatamente ao estado anterior com 1 clique."
    },
    snaps_btn_open_folder: {
        es: "Abrir carpeta",
        en: "Open folder",
        pt: "Abrir pasta"
    },
    snaps_btn_create: {
        es: "Crear snapshot ahora",
        en: "Create snapshot now",
        pt: "Criar snapshot agora"
    },
    snaps_current_title: {
        es: "Estado actual del sistema (lo que respalda cada snapshot)",
        en: "Current system state (captured by each snapshot)",
        pt: "Estado atual do sistema (salvo em cada snapshot)"
    },
    snaps_loading: {
        es: "Leyendo estado actual del sistema...",
        en: "Reading current system state...",
        pt: "Lendo estado atual do sistema..."
    },
    snaps_empty: {
        es: "Todavía no hay puntos de restauración guardados. Podés crear uno manual ahora con \"Crear snapshot ahora\" o se guardará uno automáticamente cada vez que apliques un perfil.",
        en: "No restore points saved yet. Create one manually with \"Create snapshot now\" or one will be created automatically whenever you apply a profile.",
        pt: "Ainda não há pontos de restauração salvos. Crie um manualmente com \"Criar snapshot agora\" ou um será salvo automaticamente sempre que aplicar um perfil."
    },
    snaps_row_net_dns: {
        es: "Interfaz de red / DNS",
        en: "Network interface / DNS",
        pt: "Interface de rede / DNS"
    },
    snaps_row_net_opts: {
        es: "Red (ahorro / baja latencia)",
        en: "Network (power saving / low latency)",
        pt: "Rede (economia / baixa latência)"
    },
    snaps_row_game_prio: {
        es: "Game Mode / Prioridad",
        en: "Game Mode / Priority",
        pt: "Game Mode / Prioridade"
    },
    snaps_settings_unit: {
        es: "ajustes",
        en: "settings",
        pt: "ajustes"
    },
    snaps_power_label: {
        es: "Energía",
        en: "Power",
        pt: "Energia"
    },
    snaps_btn_revert: {
        es: "Revertir",
        en: "Revert",
        pt: "Reverter"
    },
    snaps_btn_delete: {
        es: "Eliminar",
        en: "Delete",
        pt: "Excluir"
    },

    // ── Settings & Updates View ─────────────────────────────────────────────
    settings_title: {
        es: "Actualizaciones y Configuración",
        en: "Updates & Settings",
        pt: "Atualizações e Configurações"
    },
    settings_lang_title: {
        es: "Idioma de la interfaz y reportes",
        en: "Interface & report language",
        pt: "Idioma da interface e relatórios"
    },
    settings_lang_subtitle: {
        es: "Se aplica al instante en toda la aplicación sin reiniciar.",
        en: "Applies immediately across the entire app without restarting.",
        pt: "Aplicado instantaneamente em todo o aplicativo sem reiniciar."
    },
    settings_row_version: {
        es: "Versión instalada",
        en: "Installed version",
        pt: "Versão instalada"
    },
    settings_row_repo: {
        es: "Repositorio de Releases",
        en: "Releases repository",
        pt: "Repositório de Releases"
    },
    settings_row_binary: {
        es: "Binario objetivo",
        en: "Target binary",
        pt: "Binário alvo"
    },
    settings_row_pat: {
        es: "Token de acceso privado (PAT)",
        en: "Private access token (PAT)",
        pt: "Token de acesso privado (PAT)"
    },
    settings_pat_configured: {
        es: "Configurado (listo para Releases privados)",
        en: "Configured (ready for private Releases)",
        pt: "Configurado (pronto para Releases privados)"
    },
    settings_pat_missing: {
        es: "No configurado",
        en: "Not configured",
        pt: "Não configurado"
    },
    settings_row_config_file: {
        es: "Archivo de configuración",
        en: "Configuration file",
        pt: "Arquivo de configuração"
    },
    settings_unavailable: {
        es: "No disponible",
        en: "Unavailable",
        pt: "Indisponível"
    },
    settings_btn_check: {
        es: "Buscar actualizaciones",
        en: "Check for updates",
        pt: "Verificar atualizações"
    },
    settings_btn_checking: {
        es: "Verificando...",
        en: "Checking...",
        pt: "Verificando..."
    },
    settings_btn_install: {
        es: "Descargar, verificar SHA-256 y actualizar",
        en: "Download, verify SHA-256 & update",
        pt: "Baixar, verificar SHA-256 e atualizar"
    },
    settings_btn_restart: {
        es: "Reiniciar HardwareForge ahora",
        en: "Restart HardwareForge now",
        pt: "Reiniciar HardwareForge agora"
    },

    // ── Report Exports (Markdown / HTML) ────────────────────────────────────
    report_title: {
        es: "Reporte de Diagnóstico — HardwareForge",
        en: "Diagnostic Report — HardwareForge",
        pt: "Relatório de Diagnóstico — HardwareForge"
    },
    report_html_title: {
        es: "HardwareForge — Reporte Técnico de Diagnóstico",
        en: "HardwareForge — Technical Diagnostic Report",
        pt: "HardwareForge — Relatório Técnico de Diagnóstico"
    },
    report_generated_prefix: {
        es: "Generado el",
        en: "Generated on",
        pt: "Gerado em"
    },
    report_print_hint: {
        es: "Listo para imprimir o guardar como PDF (Ctrl/Cmd + P)",
        en: "Ready to print or save as PDF (Ctrl/Cmd + P)",
        pt: "Pronto para imprimir ou salvar como PDF (Ctrl/Cmd + P)"
    },
    report_date: {
        es: "Fecha",
        en: "Date",
        pt: "Data"
    },
    report_host: {
        es: "Equipo",
        en: "Host",
        pt: "Computador"
    },
    report_system: {
        es: "Sistema",
        en: "System",
        pt: "Sistema"
    },
    report_processor: {
        es: "Procesador",
        en: "Processor",
        pt: "Processador"
    },
    report_ram: {
        es: "Memoria RAM",
        en: "RAM Memory",
        pt: "Memória RAM"
    },
    report_ram_total: {
        es: "totales",
        en: "total",
        pt: "totais"
    },
    report_ram_in_use: {
        es: "en uso",
        en: "in use",
        pt: "em uso"
    },
    report_storage: {
        es: "Almacenamiento",
        en: "Storage",
        pt: "Armazenamento"
    },
    report_summary_heading: {
        es: "Resumen del Equipo",
        en: "System Summary",
        pt: "Resumo do Sistema"
    },
    report_tests_heading: {
        es: "Resultados de Pruebas Activas",
        en: "Active Hardware Test Results",
        pt: "Resultados dos Testes Ativos"
    },
    report_no_tests: {
        es: "Todavía no se ejecutaron pruebas en esta sesión.",
        en: "No diagnostic tests were run in this session.",
        pt: "Nenhum teste foi executado nesta sessão."
    },
    report_col_test: {
        es: "Prueba",
        en: "Test",
        pt: "Teste"
    },
    report_col_status: {
        es: "Estado",
        en: "Status",
        pt: "Status"
    },
    report_col_metric: {
        es: "Métrica",
        en: "Metric",
        pt: "Métrica"
    },
    report_col_detail: {
        es: "Detalle",
        en: "Details",
        pt: "Detalhes"
    },
    report_col_diag: {
        es: "Diagnóstico",
        en: "Diagnosis",
        pt: "Diagnóstico"
    },
    report_col_duration: {
        es: "Duración",
        en: "Duration",
        pt: "Duração"
    },
    report_heavy_heading: {
        es: "Suite Pesada (Workstation)",
        en: "Heavy Suite (Workstation)",
        pt: "Suíte Pesada (Workstation)"
    },
    report_col_workload: {
        es: "Carga",
        en: "Workload",
        pt: "Carga"
    },
    report_col_result: {
        es: "Resultado",
        en: "Result",
        pt: "Resultado"
    },
    report_col_time: {
        es: "Tiempo",
        en: "Time",
        pt: "Tempo"
    },
    report_file_prefix: {
        es: "HardwareForge-Reporte",
        en: "HardwareForge-Report",
        pt: "HardwareForge-Relatorio"
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;

    #[test]
    fn locale_from_tag_parses_common_variants_and_rejects_unknown() {
        assert_eq!(Locale::from_tag("en_US.UTF-8"), Some(Locale::En));
        assert_eq!(Locale::from_tag("en-GB"), Some(Locale::En));
        assert_eq!(Locale::from_tag("pt_BR"), Some(Locale::PtBr));
        assert_eq!(Locale::from_tag("pt_BR.UTF-8"), Some(Locale::PtBr));
        assert_eq!(Locale::from_tag("pt-BR"), Some(Locale::PtBr));
        assert_eq!(Locale::from_tag("pt-PT"), Some(Locale::PtBr));
        assert_eq!(Locale::from_tag("es_AR"), Some(Locale::Es));
        assert_eq!(Locale::from_tag("es-ES.UTF-8"), Some(Locale::Es));
        assert_eq!(Locale::from_tag("fr_FR.UTF-8"), None);
        assert_eq!(Locale::from_tag("C"), None);
        assert_eq!(Locale::from_tag(""), None);
    }

    #[test]
    fn all_translations_are_non_empty_for_every_locale() {
        for locale in Locale::ALL {
            assert!(!locale.code().is_empty());
            assert!(!locale.native_name().is_empty());
            let entries = Copy::for_locale(locale).all_entries();
            assert!(!entries.is_empty());
            for (key, value) in entries {
                assert!(
                    !value.trim().is_empty(),
                    "Empty translation for locale {:?}, key {}",
                    locale,
                    key
                );
            }
        }
    }

    #[test]
    fn app_config_backwards_compatible_and_roundtrips_language() {
        let legacy_json = r#"{
            "active_profile": "Gamer",
            "auto_check_updates": true
        }"#;
        let legacy: AppConfig =
            serde_json::from_str(legacy_json).expect("legacy config without language must parse");
        assert_eq!(legacy.language, None);

        let cfg = AppConfig {
            language: Some(Locale::PtBr),
            ..AppConfig::default()
        };
        assert_eq!(cfg.effective_locale(), Locale::PtBr);

        let serialized = serde_json::to_string(&cfg).expect("serialize config");
        let parsed: AppConfig = serde_json::from_str(&serialized).expect("deserialize config");
        assert_eq!(parsed.language, Some(Locale::PtBr));
        assert_eq!(parsed.effective_locale(), Locale::PtBr);
    }
}
