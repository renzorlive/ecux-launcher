//! OpenLauncher native Windows GUI built with `eframe` / `egui`.
//!
//! Full functional and visual port of `openlauncher.py` (Home, Settings, and Activity pages,
//! background worker queue, startup checks/auto-refresh, E-Sys launcher with launch options,
//! definitions/launcher updaters, chassis lookup, and desktop shortcut creation).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use egui::{
    Align, Color32, ColorImage, CornerRadius, Frame, Layout, Margin, RichText, Sense, Stroke,
    TextureHandle, TextureOptions, Vec2,
};

use ocm_core::config::{self, Config, Paths};
use ocm_core::defdb::{pipeline, runtime_defs};
use ocm_core::esys;
use ocm_core::targets::{self, TargetTables};
use ocm_core::updater;

use crate::i18n::{Translator, UI_LANGUAGES};
use crate::theme;

const REPO_URL: &str = "https://github.com/shamair28/OpenCAFDMap";
const ISSUES_URL: &str = "https://github.com/shamair28/OpenCAFDMap/issues";
const DISCUSSIONS_URL: &str = "https://github.com/shamair28/OpenCAFDMap/discussions";
const KOFI_URL: &str = "https://ko-fi.com/shamair";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Home,
    Settings,
    Activity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StatLevel {
    Ok,
    Warn,
    Bad,
    Muted,
}

impl StatLevel {
    fn color(self) -> Color32 {
        match self {
            StatLevel::Ok => theme::OK,
            StatLevel::Warn => theme::WARN,
            StatLevel::Bad => theme::BAD,
            StatLevel::Muted => theme::MUTED,
        }
    }
}

#[derive(Debug, Clone, Default)]
struct StatCard {
    value: String,
    detail: String,
    level: Option<StatLevel>,
}

impl StatCard {
    fn new(value: impl Into<String>, detail: impl Into<String>, level: StatLevel) -> Self {
        Self {
            value: value.into(),
            detail: detail.into(),
            level: Some(level),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UpdateState {
    Check,
    Available,
    Current,
    Busy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LauncherState {
    Check,
    Available,
    Current,
    Busy,
    Blocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LogKind {
    Normal,
    Err,
    Head,
    Ok,
}

#[derive(Debug, Clone)]
struct LogLine {
    text: String,
    kind: LogKind,
}

enum LauncherStatus {
    Release {
        result: std::result::Result<(Option<String>, Option<String>, bool), String>,
        silent: bool,
    },
    Git {
        result: std::result::Result<updater::GitState, String>,
        silent: bool,
    },
}

#[allow(dead_code)]
enum BgMsg {
    Log(String),
    Done,
    DefsCheck {
        result: std::result::Result<(String, String, bool), String>,
        silent: bool,
    },
    DefsUpdated(std::result::Result<String, String>),
    LauncherCheck(LauncherStatus),
    GitUpdateFinished(std::result::Result<bool, String>),
    PreviewLookup {
        result: std::result::Result<Option<String>, String>,
        is_back_to_stable: bool,
    },
    EsysLaunchReady,
    RefreshStatus,
    ShowError(String, String),
    ShowInfo(String, String),
    ReleasesFetched(std::result::Result<Vec<updater::ReleaseInfo>, String>),
    ReleaseDownloadDone(std::result::Result<String, String>),
    ExitForUpdate,
    RestartSelf,
}

#[derive(Debug, Clone)]
enum ConfirmAction {
    StartEsysAnyway,
    FullBuild,
    UpdateDefsWithLocalChanges,
    ForceGitUpdate,
    SwitchGitBranch {
        target: String,
    },
    InstallRelease {
        title: String,
        version: Option<String>,
        changed: Vec<String>,
    },
}

#[derive(Debug, Clone)]
enum Modal {
    Info {
        title: String,
        body: String,
    },
    Warning {
        title: String,
        body: String,
    },
    Error {
        title: String,
        body: String,
    },
    Confirm {
        title: String,
        body: String,
        confirm_label: String,
        cancel_label: String,
        action: ConfirmAction,
    },
}

struct SettingsForm {
    ui_language: String,
    esys_dir: String,
    psdzdata_dir: String,
    series: String,
    context: String,
    esys_ui_scale: String,
    esys_language: String,
    workspace: String,
    bimmercode_backups_dir: String,
    cheat_sheets_dir: String,
    ista_db: String,
    export_all_versions: bool,
    try_untested_esys: bool,
    experimental_java17: bool,
}

impl SettingsForm {
    fn from_cfg(cfg: &Config, targets: &TargetTables) -> Self {
        Self {
            ui_language: if cfg.ui_language == "zh-CN" {
                "zh-CN".to_string()
            } else {
                "en".to_string()
            },
            esys_dir: cfg.esys_dir.clone(),
            psdzdata_dir: cfg.psdzdata_dir.clone(),
            series: targets.series_label(&cfg.series),
            context: if cfg.context.is_empty() {
                "none".to_string()
            } else {
                cfg.context.clone()
            },
            esys_ui_scale: esys::ui_scale_value(&cfg.esys_ui_scale),
            esys_language: esys::esys_language_value(&cfg.esys_language).to_string(),
            workspace: cfg.workspace.clone(),
            bimmercode_backups_dir: cfg.bimmercode_backups_dir.clone(),
            cheat_sheets_dir: cfg.cheat_sheets_dir.clone(),
            ista_db: cfg.ista_db.clone(),
            export_all_versions: cfg.export_all_versions,
            try_untested_esys: cfg.try_untested_esys,
            experimental_java17: cfg.experimental_java17,
        }
    }
}

/// Launch the native OpenLauncher GUI window.
pub fn run_launcher() -> Result<()> {
    let root = config::default_root();
    let cfg = config::load(&root).unwrap_or_default();
    let tr = Translator::new(&cfg.ui_language);
    let app_ver = config::app_version(&root);
    let raw_title = if app_ver.is_empty() {
        "OpenLauncher - Open CAFD Map".to_string()
    } else {
        format!("OpenLauncher v{app_ver} - Open CAFD Map")
    };
    let title = tr.tr(&raw_title).into_owned();

    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1120.0, 780.0])
        .with_min_inner_size([760.0, 480.0]);
    if let Some(icon) = theme::load_window_icon(&root) {
        viewport = viewport.with_icon(Arc::new(icon));
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        &title,
        options,
        Box::new(move |cc| {
            cc.egui_ctx.options_mut(|opts| {
                opts.theme_preference = egui::ThemePreference::Dark;
                opts.fallback_theme = egui::Theme::Dark;
            });
            cc.egui_ctx.set_theme(egui::Theme::Dark);
            cc.egui_ctx
                .send_viewport_cmd(egui::ViewportCommand::SetTheme(egui::SystemTheme::Dark));
            Ok(Box::new(LauncherApp::new(cc, root, cfg)))
        }),
    )
    .map_err(|e| anyhow::anyhow!("eframe error: {e}"))
}

struct LauncherApp {
    root: PathBuf,
    cfg: Config,
    paths: Paths,
    targets: TargetTables,
    tr: Translator,
    version_tag: String,

    logo_tex: Option<TextureHandle>,
    github_tex: Option<TextureHandle>,
    kofi_tex: Option<TextureHandle>,

    page: Page,
    busy: bool,
    esys_launching: bool,
    launch_opts_open: bool,

    tx: Sender<BgMsg>,
    rx: Receiver<BgMsg>,

    started_at: Instant,
    did_defs_check: bool,
    did_launcher_check: bool,
    did_auto_refresh: bool,

    // Home status cards & hero subtitles
    stat_esys: StatCard,
    stat_psdz: StatCard,
    stat_defs: StatCard,
    stat_db: StatCard,
    esys_info: String,
    launch_sub: String,

    // Definitions update state
    defs_state: UpdateState,
    defs_installed: String,
    defs_available: Option<String>,

    // Launcher update state
    launcher_state: LauncherState,
    launcher_blocker: Option<String>,
    is_git_clone: bool,
    is_preview: bool,
    launcher_installed: Option<String>,
    launcher_new: Option<String>,
    git_state: Option<updater::GitState>,

    // Settings state
    form: SettingsForm,
    contexts_list: Vec<String>,
    ista_cache_path: String,
    ista_cache_level: &'static str,
    ista_cache_text: String,
    chassis_list: Vec<String>,
    selected_chassis: String,
    chassis_filter: String,

    // Activity log
    log_lines: Vec<LogLine>,
    last_log_line: String,

    // Modal overlay
    modal: Option<Modal>,

    // Dedicated Updater window (Stable / Pre-Release / Source rust-test)
    updater_open: bool,
    updater_channel: updater::ReleaseChannel,
    updater_loading: bool,
    updater_releases: Vec<updater::ReleaseInfo>,
    updater_error: Option<String>,
    updater_selected_tag: Option<String>,
    updater_status: Option<String>,

    // Responsive 2-column equal-height tracking for Definitions + Updates cards
    defs_updates_height: f32,
    last_defs_updates_col_w: f32,

    // Visual save feedback on the Settings page
    settings_saved_at: Option<Instant>,
}

impl LauncherApp {
    fn new(cc: &eframe::CreationContext<'_>, root: PathBuf, cfg: Config) -> Self {
        theme::configure_egui(&cc.egui_ctx);
        let logo_tex = theme::load_logo_texture(&cc.egui_ctx, &root);
        let github_tex = load_small_icon(&cc.egui_ctx, &root.join("assets").join("github-16.png"), "icon_github");
        let kofi_tex = load_small_icon(&cc.egui_ctx, &root.join("assets").join("kofi-16.png"), "icon_kofi");

        let paths = Paths::new(&root, cfg.clone());
        let targets = TargetTables::load(&paths.data.join("fa"));
        let tr = Translator::new(&cfg.ui_language);
        let raw_ver = config::app_version(&root);
        let version_tag = if raw_ver.is_empty() {
            String::new()
        } else {
            format!("v{raw_ver}")
        };

        let form = SettingsForm::from_cfg(&cfg, &targets);
        let contexts_list = list_contexts(&paths.data);
        let (ista_level, ista_text) = config::ista_db_status(&form.ista_db);
        let ista_cache_path = form.ista_db.clone();
        let chassis_list = build_chassis_list(&targets);

        let defs_installed = updater::installed_manifest(&root).version;
        let is_git_clone = updater::is_git_clone(&root);
        let is_preview = updater::is_preview(&root);
        let launcher_installed = updater::launcher_installed(&root);
        let launcher_blocker = updater::launcher_blocker(&paths);
        let launcher_state = if launcher_blocker.is_some() {
            LauncherState::Blocked
        } else {
            LauncherState::Check
        };

        let (tx, rx) = mpsc::channel();

        let default_updater_channel = if is_git_clone {
            updater::ReleaseChannel::SourceRustTest
        } else if is_preview {
            updater::ReleaseChannel::PreRelease
        } else {
            updater::ReleaseChannel::Stable
        };

        let mut app = Self {
            root,
            cfg,
            paths,
            targets,
            tr,
            version_tag,
            logo_tex,
            github_tex,
            kofi_tex,
            page: Page::Home,
            busy: false,
            esys_launching: false,
            launch_opts_open: false,
            tx,
            rx,
            started_at: Instant::now(),
            did_defs_check: false,
            did_launcher_check: false,
            did_auto_refresh: false,
            stat_esys: StatCard::default(),
            stat_psdz: StatCard::default(),
            stat_defs: StatCard::default(),
            stat_db: StatCard::default(),
            esys_info: String::new(),
            launch_sub: String::new(),
            defs_state: UpdateState::Check,
            defs_installed,
            defs_available: None,
            launcher_state,
            launcher_blocker,
            is_git_clone,
            is_preview,
            launcher_installed,
            launcher_new: None,
            git_state: None,
            form,
            contexts_list,
            ista_cache_path,
            ista_cache_level: ista_level,
            ista_cache_text: ista_text,
            chassis_list,
            selected_chassis: String::new(),
            chassis_filter: String::new(),
            log_lines: Vec::new(),
            last_log_line: "Ready.".to_string(),
            modal: None,
            updater_open: false,
            updater_channel: default_updater_channel,
            updater_loading: false,
            updater_releases: Vec::new(),
            updater_error: None,
            updater_selected_tag: None,
            updater_status: None,
            defs_updates_height: 195.0,
            last_defs_updates_col_w: 0.0,
            settings_saved_at: None,
        };
        app.refresh_status();
        app
    }

    fn t(&self, s: &str) -> String {
        self.tr.tr(s).into_owned()
    }

    fn write_log(&mut self, line: impl Into<String>) {
        let text = line.into();
        let up = text.trim_start().to_ascii_uppercase();
        let kind = if up.starts_with("FAILED")
            || up.starts_with("UPDATE FAILED")
            || up.starts_with("LAUNCHER UPDATE FAILED")
            || up.starts_with("ERROR")
        {
            LogKind::Err
        } else if text.starts_with("==") {
            LogKind::Head
        } else if up.starts_with("DONE")
            || up.starts_with("E-SYS STARTED")
            || up.starts_with("SETTINGS SAVED")
            || up.starts_with("SHORTCUT CREATED")
        {
            LogKind::Ok
        } else {
            LogKind::Normal
        };
        if !text.trim().is_empty() {
            self.last_log_line = text.trim().to_string();
        }
        self.log_lines.push(LogLine { text, kind });
    }

    fn refresh_status(&mut self) {
        self.paths = Paths::new(&self.root, self.cfg.clone());
        let esys_dir = Path::new(&self.cfg.esys_dir);
        let esys_ok = !self.cfg.esys_dir.is_empty()
            && esys_dir.join("lib").join("esysGui.jar").exists();
        let psdz_ok = !self.paths.psdzdata.as_os_str().is_empty()
            && self.paths.psdzdata.join("swe").join("cafd").is_dir();
        let n_defs = count_matching_files(&self.paths.generated, "CAFD_", ".xml");
        let ver = if esys_ok {
            esys::esys_version(esys_dir)
        } else {
            String::new()
        };
        let java_ver = if esys_ok {
            esys::java_major(esys_dir)
        } else {
            None
        };

        // 1. E-Sys status card
        if esys_ok {
            let folder_name = esys_dir
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| self.cfg.esys_dir.clone());
            let val = if ver.is_empty() {
                self.t("Found")
            } else {
                ver.clone()
            };
            let (detail, level) = match java_ver {
                Some(j) if j > esys::NASHORN_LAST && !self.cfg.experimental_java17 => (
                    format!("Java {j} · {folder_name}"),
                    StatLevel::Warn,
                ),
                Some(j) => (format!("Java {j} · {folder_name}"), StatLevel::Ok),
                None => (folder_name, StatLevel::Ok),
            };
            self.stat_esys = StatCard::new(val, detail, level);
        } else {
            self.stat_esys = StatCard::new(
                self.t("Not found"),
                self.t("Set the E-Sys folder in Settings"),
                StatLevel::Bad,
            );
        }

        // 2. psdzdata status card
        if psdz_ok {
            let psdz_str = self.paths.psdzdata.to_string_lossy().into_owned();
            self.stat_psdz = StatCard::new(self.t("Ready"), psdz_str, StatLevel::Ok);
        } else {
            self.stat_psdz = StatCard::new(
                self.t("Not found"),
                self.t("Check the psdzdata folder"),
                StatLevel::Bad,
            );
        }

        // 3. E-Sys labels status card
        let on_demand_on = self.cfg.launch_labels && self.cfg.launch_on_demand;
        if n_defs > 0 {
            let val = self.t(&format!("{} CAFDs", format_thousands(n_defs)));
            let (detail, level) = if on_demand_on {
                (self.t("Others built on demand"), StatLevel::Ok)
            } else {
                ("On-demand labels off".to_string(), StatLevel::Warn)
            };
            self.stat_defs = StatCard::new(val, detail, level);
        } else if on_demand_on {
            self.stat_defs = StatCard::new(
                self.t("On demand"),
                self.t("Built as you open CAFDs"),
                StatLevel::Ok,
            );
        } else {
            self.stat_defs = StatCard::new(
                self.t("On demand"),
                "On-demand labels off".to_string(),
                StatLevel::Warn,
            );
        }

        // 4. Backup Editor status card
        let bc_db = self.paths.workspace.join("cafd_defs_backups.sqlite");
        let bc_cache = self.paths.workspace.join("cafd_cache").join("backups");
        let n_orig = count_backup_files(&self.paths.bc.join("originals"));
        if bc_db.exists() {
            let n_cache = count_matching_files(&bc_cache, "cafd_", ".xml.gz");
            let detail = if n_cache > 0 {
                self.t(&format!(
                    "{} CAFD versions from your backups",
                    format_thousands(n_cache)
                ))
            } else if n_orig > 0 {
                self.t(&format!("{n_orig} backups"))
            } else {
                self.t("Definitions built")
            };
            self.stat_db = StatCard::new(self.t("Ready"), detail, StatLevel::Ok);
        } else {
            let detail = if n_orig > 0 {
                format!("{} ({})", self.t("Built when you open it"), self.t(&format!("{n_orig} backups")))
            } else {
                self.t("Built when you open it")
            };
            self.stat_db = StatCard::new(self.t("On demand"), detail, StatLevel::Ok);
        }

        // Hero subtitles
        self.esys_info = if esys_ok {
            self.t(&format!("E-Sys {ver}\nmain series {}", self.cfg.series))
        } else {
            String::new()
        };
        self.launch_sub = if !ver.is_empty() {
            self.t(&format!("Launch E-Sys {ver} or BimmerCode Backup Editor"))
        } else {
            self.t("Launch E-Sys or BimmerCode Backup Editor")
        };

        // Refresh updater metadata
        self.defs_installed = updater::installed_manifest(&self.root).version;
        self.is_git_clone = updater::is_git_clone(&self.root);
        self.is_preview = updater::is_preview(&self.root);
        self.launcher_installed = updater::launcher_installed(&self.root);
        self.launcher_blocker = updater::launcher_blocker(&self.paths);
        if self.launcher_blocker.is_some() {
            self.launcher_state = LauncherState::Blocked;
        } else if self.launcher_state == LauncherState::Blocked {
            self.launcher_state = LauncherState::Check;
        }
    }

    fn refresh_ista_cache(&mut self) {
        if self.form.ista_db != self.ista_cache_path {
            let (lvl, txt) = config::ista_db_status(&self.form.ista_db);
            self.ista_cache_path = self.form.ista_db.clone();
            self.ista_cache_level = lvl;
            self.ista_cache_text = txt;
        }
    }

    fn save_settings(&mut self, quiet: bool) {
        self.cfg.ui_language = self.form.ui_language.trim().to_string();
        self.cfg.esys_dir = self.form.esys_dir.trim().to_string();
        self.cfg.psdzdata_dir = self.form.psdzdata_dir.trim().to_string();
        let sc = targets::series_code(&self.form.series);
        self.cfg.series = if sc.is_empty() {
            "G020".to_string()
        } else {
            sc
        };
        self.cfg.context = self.form.context.trim().to_string();
        self.cfg.esys_ui_scale = esys::ui_scale_value(&self.form.esys_ui_scale);
        self.cfg.esys_language = esys::esys_language_value(&self.form.esys_language).to_string();
        self.cfg.workspace = self.form.workspace.trim().to_string();
        self.cfg.bimmercode_backups_dir = self.form.bimmercode_backups_dir.trim().to_string();
        self.cfg.cheat_sheets_dir = self.form.cheat_sheets_dir.trim().to_string();
        self.cfg.ista_db = self.form.ista_db.trim().to_string();
        self.cfg.export_all_versions = self.form.export_all_versions;
        self.cfg.try_untested_esys = self.form.try_untested_esys;
        self.cfg.experimental_java17 = self.form.experimental_java17;

        if let Err(e) = config::save(&self.root, &self.cfg) {
            self.write_log(format!("ERROR: could not save config.json: {e}"));
            if !quiet {
                self.modal = Some(Modal::Error {
                    title: self.t("Settings"),
                    body: format!("Could not save config.json:\n{e}"),
                });
            }
            return;
        }
        if let Ok(reloaded) = config::load(&self.root) {
            self.cfg = reloaded;
        }
        self.tr = Translator::new(&self.cfg.ui_language);
        self.form.workspace = self.cfg.workspace.clone();
        self.form.series = self.targets.series_label(&self.cfg.series);
        self.form.esys_ui_scale = esys::ui_scale_value(&self.cfg.esys_ui_scale);
        self.form.esys_language = esys::esys_language_value(&self.cfg.esys_language).to_string();
        self.refresh_status();

        if !quiet {
            self.settings_saved_at = Some(Instant::now());
            self.write_log("Settings saved to config.json");
            let bad = config::ista_db_problem(&self.cfg.ista_db);
            if !bad.is_empty() {
                self.write_log(format!(
                    "ISTA DiagDocDb: {bad}. Builds use the shipped option titles instead."
                ));
                let body = format!(
                    "This file can't be used as the ISTA DiagDocDb:\n{}\n\n{bad}.\n\n\
                     It's optional: Build definitions uses the option titles that ship with Open CAFD Map \
                     instead. Clear the field if you don't have a decrypted copy.",
                    self.cfg.ista_db
                );
                self.modal = Some(Modal::Warning {
                    title: "ISTA DiagDocDb".to_string(),
                    body: self.t(&body),
                });
            }
        }
    }

    fn save_launch_option(&mut self, label: &str, on: bool) {
        if let Err(e) = config::save(&self.root, &self.cfg) {
            self.write_log(format!("ERROR: could not save config.json: {e}"));
        } else {
            self.write_log(format!(
                "Launch option: {label} {} (from the next E-Sys start)",
                if on { "on" } else { "off" }
            ));
        }
        self.refresh_status();
    }

    fn all_launch_options_on(&mut self) {
        self.cfg.launch_labels = true;
        self.cfg.launch_on_demand = true;
        self.cfg.launch_tools = true;
        self.cfg.launch_backup = true;
        self.cfg.launch_clean = false;
        if let Err(e) = config::save(&self.root, &self.cfg) {
            self.write_log(format!("ERROR: could not save config.json: {e}"));
        } else {
            self.write_log("Launch options: all features on (from the next E-Sys start)");
        }
        self.refresh_status();
    }

    // ------------------------------------------------------------------ background tasks

    fn drain_messages(&mut self, ctx: &egui::Context) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                BgMsg::Log(line) => self.write_log(line),
                BgMsg::Done => {
                    self.busy = false;
                    self.refresh_status();
                }
                BgMsg::RefreshStatus => {
                    self.refresh_status();
                }
                BgMsg::EsysLaunchReady => {
                    self.esys_launching = false;
                    self.refresh_status();
                }
                BgMsg::DefsCheck { result, silent } => match result {
                    Ok((cur, new, avail)) => {
                        self.defs_installed = cur.clone();
                        self.defs_available = Some(new.clone());
                        self.defs_state = if avail {
                            UpdateState::Available
                        } else {
                            UpdateState::Current
                        };
                        if !silent {
                            self.write_log(format!(
                                "Definitions: installed {cur}, available {new}{}",
                                if avail { " - update available" } else { "" }
                            ));
                        }
                    }
                    Err(e) => {
                        self.defs_state = UpdateState::Check;
                        if !silent {
                            self.write_log(format!("Update check: {e}"));
                        }
                    }
                },
                BgMsg::DefsUpdated(res) => match res {
                    Ok(ver) => {
                        self.defs_installed = ver.clone();
                        self.defs_available = Some(ver);
                        self.defs_state = UpdateState::Current;
                        // Reload target tables in case data/fa was updated
                        self.targets = TargetTables::load(&self.paths.data.join("fa"));
                        self.chassis_list = build_chassis_list(&self.targets);
                        self.contexts_list = list_contexts(&self.paths.data);
                    }
                    Err(e) => {
                        self.write_log(format!("UPDATE FAILED: {e}"));
                        self.defs_state = UpdateState::Check;
                    }
                },
                BgMsg::LauncherCheck(status) => match status {
                    LauncherStatus::Git { result, silent } => match result {
                        Ok(g) => {
                            let avail = g.behind > 0;
                            self.launcher_state = if self.launcher_blocker.is_some() {
                                LauncherState::Blocked
                            } else if avail {
                                LauncherState::Available
                            } else {
                                LauncherState::Current
                            };
                            if !silent || avail {
                                self.write_log(format!(
                                    "Launcher (git clone): {} @ {}, origin/{} @ {}{}",
                                    g.branch,
                                    g.head,
                                    g.target,
                                    g.latest,
                                    if avail {
                                        format!(" - {} new commit(s) (Updates > Update launcher)", g.behind)
                                    } else {
                                        String::new()
                                    }
                                ));
                            }
                            self.git_state = Some(g);
                        }
                        Err(e) => {
                            self.launcher_state = if self.launcher_blocker.is_some() {
                                LauncherState::Blocked
                            } else {
                                LauncherState::Check
                            };
                            if !silent {
                                self.write_log(format!("Launcher update check: {e}"));
                            }
                        }
                    },
                    LauncherStatus::Release { result, silent } => match result {
                        Ok((cur, new, avail)) => {
                            self.launcher_installed = cur.clone();
                            if avail {
                                self.launcher_new = new.clone();
                            }
                            self.launcher_state = if self.launcher_blocker.is_some() {
                                LauncherState::Blocked
                            } else if avail {
                                LauncherState::Available
                            } else {
                                LauncherState::Current
                            };
                            if !silent || avail {
                                let cur_s = cur.as_deref().unwrap_or("?");
                                let new_s = new.as_deref().unwrap_or("?");
                                self.write_log(format!(
                                    "Launcher: installed v{cur_s}, newest v{new_s}{}",
                                    if avail {
                                        " - update available (Updates > Update launcher)"
                                    } else {
                                        ""
                                    }
                                ));
                            }
                        }
                        Err(e) => {
                            self.launcher_state = if self.launcher_blocker.is_some() {
                                LauncherState::Blocked
                            } else {
                                LauncherState::Check
                            };
                            if !silent {
                                self.write_log(format!("Launcher update check: {e}"));
                            }
                        }
                    },
                },
                BgMsg::GitUpdateFinished(res) => {
                    self.busy = false;
                    match res {
                        Ok(_) => {
                            self.launcher_state = LauncherState::Current;
                        }
                        Err(_) => {
                            self.launcher_state = LauncherState::Check;
                        }
                    }
                    self.refresh_status();
                }
                BgMsg::PreviewLookup {
                    result,
                    is_back_to_stable,
                } => {
                    self.launcher_state = if self.launcher_blocker.is_some() {
                        LauncherState::Blocked
                    } else {
                        LauncherState::Check
                    };
                    let title = if is_back_to_stable {
                        "Back to stable"
                    } else {
                        "Try the preview"
                    };
                    match result {
                        Err(e) => {
                            let prefix = if is_back_to_stable {
                                "Looking for the stable release"
                            } else {
                                "Looking for the preview"
                            };
                            self.write_log(format!("{prefix}: {e}"));
                        }
                        Ok(None) => {
                            let body = if is_back_to_stable {
                                "No stable release was found. Check again later."
                            } else {
                                "There's no preview newer than this version right now. Check again later."
                            };
                            self.modal = Some(Modal::Info {
                                title: self.t(title),
                                body: body.to_string(),
                            });
                        }
                        Ok(Some(ver)) => {
                            if !is_back_to_stable {
                                if let Some(cur) = updater::launcher_installed(&self.root) {
                                    if updater::vtuple(&ver) <= updater::vtuple(&cur) {
                                        self.modal = Some(Modal::Info {
                                            title: self.t(title),
                                            body: "There's no preview newer than this version right now. Check again later.".to_string(),
                                        });
                                        continue;
                                    }
                                }
                            }
                            let what = if is_back_to_stable {
                                format!("OpenLauncher v{ver}")
                            } else {
                                format!("the OpenLauncher v{ver} preview")
                            };
                            let question = if is_back_to_stable {
                                "Go back to stable now?"
                            } else {
                                "Install the preview now?"
                            };
                            let extra = if is_back_to_stable {
                                ""
                            } else {
                                "\n\nTo come back: Updates > Back to stable (installs the newest stable release)."
                            };
                            self.prompt_install_release(title, &what, question, Some(ver), extra);
                        }
                    }
                }
                BgMsg::ShowError(title, body) => {
                    self.modal = Some(Modal::Error { title, body });
                }
                BgMsg::ShowInfo(title, body) => {
                    self.modal = Some(Modal::Info { title, body });
                }
                BgMsg::ReleasesFetched(res) => {
                    self.updater_loading = false;
                    match res {
                        Ok(rels) => {
                            self.updater_error = None;
                            self.updater_releases = rels;
                            self.updater_status = Some(format!(
                                "Loaded {} published release(s) from {}",
                                self.updater_releases.len(),
                                updater::UPDATE_REPO
                            ));
                        }
                        Err(e) => {
                            self.updater_error = Some(e.clone());
                            self.write_log(format!("Updater release lookup: {e}"));
                        }
                    }
                }
                BgMsg::ReleaseDownloadDone(res) => {
                    self.busy = false;
                    match res {
                        Ok(msg) => {
                            self.updater_status = Some(msg.clone());
                            self.modal = Some(Modal::Info {
                                title: "OpenLauncher Updater".to_string(),
                                body: msg,
                            });
                        }
                        Err(e) => {
                            self.updater_status = Some(format!("Failed: {e}"));
                            self.modal = Some(Modal::Error {
                                title: "OpenLauncher Updater".to_string(),
                                body: e,
                            });
                        }
                    }
                }
                BgMsg::ExitForUpdate => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                BgMsg::RestartSelf => {
                    if let Ok(exe) = std::env::current_exe() {
                        let _ = Command::new(exe).current_dir(&self.root).spawn();
                    }
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }

    fn tick_startup_timers(&mut self, ctx: &egui::Context) {
        let elapsed = self.started_at.elapsed();
        if !self.did_defs_check && elapsed >= Duration::from_millis(800) {
            self.did_defs_check = true;
            self.check_updates(ctx, true);
        }
        if !self.did_launcher_check && elapsed >= Duration::from_millis(1200) {
            self.did_launcher_check = true;
            self.check_launcher(ctx, true);
        }
        if !self.did_auto_refresh && elapsed >= Duration::from_millis(1500) {
            self.did_auto_refresh = true;
            self.refresh_definitions(ctx);
        }
        if !self.did_auto_refresh {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }

    fn check_updates(&mut self, ctx: &egui::Context, silent: bool) {
        if self.busy {
            return;
        }
        if !silent {
            self.save_settings(true);
        }
        self.defs_state = UpdateState::Busy;
        let root = self.root.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let result = updater::check_definitions(&root).map_err(|e| e.to_string());
            send_bg(&tx, &ctx, BgMsg::DefsCheck { result, silent });
        });
    }

    fn refresh_definitions(&mut self, ctx: &egui::Context) {
        if self.busy || !pipeline::needs_refresh(&self.paths) {
            return;
        }
        self.busy = true;
        self.write_log(
            "Your definitions were made by another OpenLauncher or definitions version: applying the \
             installed names to them (Start E-Sys is available again when this is done)",
        );
        let paths = self.paths.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let res = pipeline::refresh(&paths, &mut |line| {
                send_bg(&tx, &ctx, BgMsg::Log(line.to_string()));
            });
            if let Err(e) = res {
                send_bg(
                    &tx,
                    &ctx,
                    BgMsg::Log(format!("FAILED: {e} (press Apply names to retry)")),
                );
            }
            send_bg(&tx, &ctx, BgMsg::Done);
        });
    }

    fn update_defs_clicked(&mut self, ctx: &egui::Context) {
        if self.defs_state == UpdateState::Available {
            self.request_update_defs(ctx);
        } else {
            self.check_updates(ctx, false);
        }
    }

    fn request_update_defs(&mut self, ctx: &egui::Context) {
        if self.busy {
            return;
        }
        let changed = updater::local_changes(&self.root).unwrap_or_default();
        if !changed.is_empty() {
            let body = format!(
                "You changed or added {} file(s) in names/definitions/data (e.g. {}).\n\
                 They will be backed up to workspace\\backups and replaced by the published versions. Continue?",
                changed.len(),
                changed[0]
            );
            self.modal = Some(Modal::Confirm {
                title: "Update definitions".to_string(),
                body: self.t(&body),
                confirm_label: "Continue".to_string(),
                cancel_label: "Cancel".to_string(),
                action: ConfirmAction::UpdateDefsWithLocalChanges,
            });
            return;
        }
        self.start_update_defs(ctx);
    }

    fn start_update_defs(&mut self, ctx: &egui::Context) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.defs_state = UpdateState::Busy;
        let paths = self.paths.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let res: Result<String> = (|| {
                let updated = updater::update_definitions(&paths, |line| {
                    send_bg(&tx, &ctx, BgMsg::Log(line.to_string()));
                })?;
                if updated.is_some() {
                    pipeline::refresh(&paths, &mut |line| {
                        send_bg(&tx, &ctx, BgMsg::Log(line.to_string()));
                    })?;
                }
                Ok(updater::installed_manifest(&paths.root).version)
            })();
            send_bg(
                &tx,
                &ctx,
                BgMsg::DefsUpdated(res.map_err(|e| e.to_string())),
            );
            send_bg(&tx, &ctx, BgMsg::Done);
        });
    }

    fn check_launcher(&mut self, ctx: &egui::Context, silent: bool) {
        if updater::launcher_blocker(&self.paths).is_some() {
            self.launcher_state = LauncherState::Blocked;
            return;
        }
        self.launcher_state = LauncherState::Busy;
        let root = self.root.clone();
        let is_git = updater::is_git_clone(&root);
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            if is_git {
                let result = updater::git_state(&root, true, None).map_err(|e| e.to_string());
                send_bg(
                    &tx,
                    &ctx,
                    BgMsg::LauncherCheck(LauncherStatus::Git { result, silent }),
                );
            } else {
                let result = updater::launcher_check(&root).map_err(|e| e.to_string());
                send_bg(
                    &tx,
                    &ctx,
                    BgMsg::LauncherCheck(LauncherStatus::Release { result, silent }),
                );
            }
        });
    }

    fn launcher_clicked(&mut self, ctx: &egui::Context) {
        if self.launcher_state == LauncherState::Available {
            self.do_launcher_update(ctx);
        } else {
            self.check_launcher(ctx, false);
        }
    }

    fn launcher_update_allowed(&mut self, title: &str) -> bool {
        if self.busy {
            self.modal = Some(Modal::Info {
                title: self.t(title),
                body: self.t("Wait for the current task to finish first."),
            });
            return false;
        }
        if esys::is_esys_running() {
            self.modal = Some(Modal::Warning {
                title: self.t(title),
                body: self.t(
                    "Close E-Sys first: it runs Open CAFD Map's files from this install, and the update replaces them.",
                ),
            });
            return false;
        }
        true
    }

    fn do_launcher_update(&mut self, ctx: &egui::Context) {
        if !self.launcher_update_allowed("Update launcher") {
            return;
        }
        if updater::is_git_clone(&self.root) {
            self.start_git_update(ctx, false, None);
            return;
        }
        let new = self.launcher_new.clone();
        let what = match &new {
            Some(v) => format!("OpenLauncher v{v}"),
            None => "the latest release".to_string(),
        };
        self.prompt_install_release("Update launcher", &what, "Update now?", new, "");
    }

    fn force_launcher_update(&mut self) {
        if !self.launcher_update_allowed("Force update") {
            return;
        }
        let target = updater::git_target(&self.root);
        let body = format!(
            "This moves the git clone in\n{}\nto origin/{target}, even if you changed files or made commits. \
             Nothing is lost:\n\n\
               - uncommitted changes are saved to a git stash (git stash list)\n\
               - local commits are saved to a branch named openlauncher-backup-<time>\n\n\
             Your workspace and config.json are not touched. Force update now?",
            self.root.display()
        );
        self.modal = Some(Modal::Confirm {
            title: self.t("Force update"),
            body: self.t(&body),
            confirm_label: self.t("Force update"),
            cancel_label: "Cancel".to_string(),
            action: ConfirmAction::ForceGitUpdate,
        });
    }

    fn open_updater_window(&mut self, ctx: &egui::Context) {
        self.updater_open = true;
        if self.updater_releases.is_empty() && !self.updater_loading {
            self.fetch_updater_releases(ctx);
        }
        if self.is_git_clone && self.git_state.is_none() {
            self.check_launcher(ctx, true);
        }
    }

    fn fetch_updater_releases(&mut self, ctx: &egui::Context) {
        if self.updater_loading {
            return;
        }
        self.updater_loading = true;
        self.updater_error = None;
        self.updater_status = Some(format!(
            "Fetching releases from github.com/{} ...",
            updater::UPDATE_REPO
        ));
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let res = updater::fetch_release_infos().map_err(|e| e.to_string());
            send_bg(&tx, &ctx, BgMsg::ReleasesFetched(res));
        });
    }

    fn start_download_release_to_dir(
        &mut self,
        ctx: &egui::Context,
        release: updater::ReleaseInfo,
        target_dir: PathBuf,
    ) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.updater_status = Some(format!(
            "Downloading {} into {} ...",
            release.tag_name,
            target_dir.display()
        ));
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let res = updater::download_and_extract_release(&release, &target_dir, |line| {
                send_bg(&tx, &ctx, BgMsg::Log(line.to_string()));
            });
            match res {
                Ok(()) => send_bg(
                    &tx,
                    &ctx,
                    BgMsg::ReleaseDownloadDone(Ok(format!(
                        "Downloaded and extracted OpenLauncher {} into:\n{}",
                        release.tag_name,
                        target_dir.display()
                    ))),
                ),
                Err(e) => {
                    send_bg(&tx, &ctx, BgMsg::Log(format!("RELEASE DOWNLOAD FAILED: {e}")));
                    send_bg(&tx, &ctx, BgMsg::ReleaseDownloadDone(Err(e.to_string())));
                }
            }
        });
    }

    #[allow(dead_code)]
    fn try_preview(&mut self, ctx: &egui::Context) {
        let title = "Try the preview";
        if !self.launcher_update_allowed(title) {
            return;
        }
        let back = "\n\nTo come back: Updates > Back to stable (installs the newest stable release).";
        if updater::is_git_clone(&self.root) {
            let body = format!(
                "This switches the git clone in\n{}\nto the {} branch (v3 preview) and restarts OpenLauncher. \
                 Uncommitted changes are saved to a git stash and local commits to a backup branch first. \
                 Your workspace and config.json are not touched.{back}\n\nSwitch now?",
                self.root.display(),
                updater::PREVIEW_BRANCH
            );
            self.modal = Some(Modal::Confirm {
                title: self.t(title),
                body,
                confirm_label: "Switch now".to_string(),
                cancel_label: "Cancel".to_string(),
                action: ConfirmAction::SwitchGitBranch {
                    target: updater::PREVIEW_BRANCH.to_string(),
                },
            });
            return;
        }
        self.launcher_state = LauncherState::Busy;
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let result = updater::fetch_releases()
                .map(|rels| updater::preview_latest_for(updater::CHANNEL, &rels))
                .map_err(|e| e.to_string());
            send_bg(
                &tx,
                &ctx,
                BgMsg::PreviewLookup {
                    result,
                    is_back_to_stable: false,
                },
            );
        });
    }

    #[allow(dead_code)]
    fn back_to_stable(&mut self, ctx: &egui::Context) {
        let title = "Back to stable";
        if !self.launcher_update_allowed(title) {
            return;
        }
        if updater::is_git_clone(&self.root) {
            let body = format!(
                "This switches the git clone in\n{}\nback to the {} branch (stable launcher) and restarts \
                 OpenLauncher. Uncommitted changes are saved to a git stash and local commits to a backup \
                 branch first. Your workspace and config.json are not touched.\n\nSwitch now?",
                self.root.display(),
                updater::GIT_BRANCH
            );
            self.modal = Some(Modal::Confirm {
                title: self.t(title),
                body: self.t(&body),
                confirm_label: "Switch now".to_string(),
                cancel_label: "Cancel".to_string(),
                action: ConfirmAction::SwitchGitBranch {
                    target: updater::GIT_BRANCH.to_string(),
                },
            });
            return;
        }
        self.launcher_state = LauncherState::Busy;
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let result = updater::fetch_releases()
                .map(|rels| updater::stable_target_for(updater::CHANNEL, &rels))
                .map_err(|e| e.to_string());
            send_bg(
                &tx,
                &ctx,
                BgMsg::PreviewLookup {
                    result,
                    is_back_to_stable: true,
                },
            );
        });
    }

    fn prompt_install_release(
        &mut self,
        title: &str,
        what: &str,
        question: &str,
        version: Option<String>,
        extra: &str,
    ) {
        let changed = updater::local_changes(&self.root).unwrap_or_default();
        let note = if !changed.is_empty() {
            format!(
                "\n\nYou changed or added {} file(s) in names/definitions/data (e.g. {}); \
                 setup replaces those folders, so they are backed up to workspace\\backups first.",
                changed.len(),
                changed[0]
            )
        } else {
            String::new()
        };
        let body = format!(
            "OpenLauncher closes and {what} is installed into\n{}\n\
             Your workspace and settings are kept. OpenLauncher starts again when it's done.{extra}{note}\n\n{question}",
            self.root.display()
        );
        self.modal = Some(Modal::Confirm {
            title: self.t(title),
            body,
            confirm_label: self.t(title),
            cancel_label: "Cancel".to_string(),
            action: ConfirmAction::InstallRelease {
                title: self.t(title),
                version,
                changed,
            },
        });
    }

    fn start_install_release(
        &mut self,
        ctx: &egui::Context,
        title: String,
        version: Option<String>,
        changed: Vec<String>,
    ) {
        self.busy = true;
        self.launcher_state = LauncherState::Busy;
        let paths = self.paths.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            if !changed.is_empty() {
                match updater::backup_local_changes(
                    &paths.root,
                    &paths.workspace,
                    &changed,
                    "launcher-update",
                    None,
                ) {
                    Ok(bdir) => send_bg(
                        &tx,
                        &ctx,
                        BgMsg::Log(format!(
                            "Backed up {} edited file(s) to {}",
                            changed.len(),
                            bdir.display()
                        )),
                    ),
                    Err(e) => {
                        send_bg(&tx, &ctx, BgMsg::ShowError(title, e.to_string()));
                        send_bg(&tx, &ctx, BgMsg::Done);
                        return;
                    }
                }
            }
            match updater::launcher_update(&paths, version.as_deref(), |line| {
                send_bg(&tx, &ctx, BgMsg::Log(line.to_string()));
            }) {
                Ok(()) => {
                    thread::sleep(Duration::from_millis(300));
                    send_bg(&tx, &ctx, BgMsg::ExitForUpdate);
                }
                Err(e) => {
                    send_bg(&tx, &ctx, BgMsg::ShowError(title, e.to_string()));
                    send_bg(&tx, &ctx, BgMsg::Done);
                }
            }
        });
    }

    fn start_git_update(&mut self, ctx: &egui::Context, force: bool, target: Option<String>) {
        self.busy = true;
        self.launcher_state = LauncherState::Busy;
        let root = self.root.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let res = updater::git_update(&root, force, target.as_deref(), |line| {
                send_bg(&tx, &ctx, BgMsg::Log(line.to_string()));
            });
            match res {
                Ok(true) => {
                    send_bg(
                        &tx,
                        &ctx,
                        BgMsg::Log("Restarting OpenLauncher on the updated code...".to_string()),
                    );
                    thread::sleep(Duration::from_millis(200));
                    send_bg(&tx, &ctx, BgMsg::RestartSelf);
                }
                Ok(false) => {
                    send_bg(&tx, &ctx, BgMsg::GitUpdateFinished(Ok(false)));
                }
                Err(e) => {
                    send_bg(
                        &tx,
                        &ctx,
                        BgMsg::Log(format!("LAUNCHER UPDATE FAILED: {e}")),
                    );
                    if !force {
                        send_bg(
                            &tx,
                            &ctx,
                            BgMsg::Log(
                                "If the clone has local edits or commits, Force update saves them and updates anyway."
                                    .to_string(),
                            ),
                        );
                    }
                    send_bg(&tx, &ctx, BgMsg::GitUpdateFinished(Err(e.to_string())));
                }
            }
        });
    }

    fn build_question(&self) -> String {
        let (_, titles) = config::ista_db_status(&self.cfg.ista_db);
        let on_demand = self.cfg.launch_labels && self.cfg.launch_on_demand;
        let (head, esys_line) = if on_demand {
            (
                "You don't need a full build anymore.",
                "\u{2022} E-Sys: OpenLauncher names each CAFD the first time you open it.",
            )
        } else {
            (
                "The Backup Editor doesn't need a full build anymore.",
                "\u{2022} E-Sys: Build labels on demand is off in Launch options, so E-Sys only shows names \
                 for CAFDs a full build has built. Turn it on and you don't need this.",
            )
        };
        format!(
            "{head}\n\n{esys_line}\n\
             \u{2022} BimmerCode Backup Editor: when you open it or import backups, it builds definitions for only \
             the CAFDs in your backups, usually in under a minute.\n\n\
             A full build reads every CAFD in your psdzdata for one main series and can take half an hour or \
             more. It's only needed for the command-line search tools.\n\n\
             Option titles: {titles}.\n\nRun a full build anyway?"
        )
    }

    fn request_step(&mut self, ctx: &egui::Context, step: &str) {
        if self.busy {
            return;
        }
        self.save_settings(true);
        if step == "build" {
            let java_exe = Path::new(&self.cfg.esys_dir)
                .join("jre")
                .join("bin")
                .join("java.exe");
            if self.cfg.esys_dir.is_empty() || !java_exe.exists() {
                self.modal = Some(Modal::Error {
                    title: self.t("E-Sys"),
                    body: self.t("Set the E-Sys folder first (it is used to decrypt your psdzdata)."),
                });
                return;
            }
            let q = self.build_question();
            self.modal = Some(Modal::Confirm {
                title: self.t("Build definitions"),
                body: self.t(&q),
                confirm_label: "Build anyway".to_string(),
                cancel_label: "Cancel".to_string(),
                action: ConfirmAction::FullBuild,
            });
            return;
        }
        self.start_step(ctx, step);
    }

    fn start_step(&mut self, ctx: &egui::Context, step: &str) {
        if self.busy {
            return;
        }
        self.busy = true;
        let paths = self.paths.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let step_owned = step.to_string();
        thread::spawn(move || {
            let res: Result<()> = match step_owned.as_str() {
                "check" => pipeline::check(&paths, &mut |line| {
                    send_bg(&tx, &ctx, BgMsg::Log(line.to_string()));
                })
                .map(|r| {
                    if !r.summary.is_empty() {
                        send_bg(&tx, &ctx, BgMsg::Log(r.summary));
                    }
                }),
                "build" => pipeline::build(&paths, true, &mut |line| {
                    send_bg(&tx, &ctx, BgMsg::Log(line.to_string()));
                }),
                _ => pipeline::build(&paths, false, &mut |line| {
                    send_bg(&tx, &ctx, BgMsg::Log(line.to_string()));
                }),
            };
            if let Err(e) = res {
                send_bg(&tx, &ctx, BgMsg::Log(format!("FAILED: {e}")));
            }
            send_bg(&tx, &ctx, BgMsg::Done);
        });
    }

    fn request_start_esys(&mut self, ctx: &egui::Context) {
        if self.busy || self.esys_launching {
            return;
        }
        self.save_settings(true);
        if esys::is_esys_running() {
            self.modal = Some(Modal::Confirm {
                title: self.t("E-Sys is already running"),
                body: self.t(
                    "An E-Sys window is already open. Two E-Sys instances can conflict (PsdZ). Start another one anyway?",
                ),
                confirm_label: self.t("Start E-Sys"),
                cancel_label: "Cancel".to_string(),
                action: ConfirmAction::StartEsysAnyway,
            });
            return;
        }
        self.launch_esys_now(ctx);
    }

    fn launch_esys_now(&mut self, ctx: &egui::Context) {
        if let Err(e) = esys::check_esys(Path::new(&self.cfg.esys_dir)) {
            self.modal = Some(Modal::Error {
                title: self.t("Start E-Sys"),
                body: e.to_string(),
            });
            return;
        }
        if self.cfg.launch_clean {
            match esys::launch(&self.paths, None) {
                Ok(child) => {
                    let bat = Path::new(&self.cfg.esys_dir).join("E-Sys.bat");
                    self.write_log(format!(
                        "E-Sys started with a clean boot: {} as it is (pid {}), without OpenLauncher's features. \
                         Turn Clean boot off in Launch options for labels and tools.",
                        bat.display(),
                        child.id()
                    ));
                }
                Err(e) => {
                    self.modal = Some(Modal::Error {
                        title: self.t("Start E-Sys (clean boot)"),
                        body: e.to_string(),
                    });
                }
            }
            return;
        }

        self.esys_launching = true;
        let paths = self.paths.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let run: Result<()> = (|| {
                let java_ver = esys::check_java(&paths, |line| {
                    send_bg(&tx, &ctx, BgMsg::Log(line.to_string()));
                })?;
                if paths.cfg.launch_labels {
                    runtime_defs::run_runtime_defs(
                        &paths.root,
                        &[],
                        false,
                        true,
                        Some(&paths.cfg.series),
                        Some(&paths.cfg.esys_dir),
                        &mut |line| {
                            send_bg(&tx, &ctx, BgMsg::Log(line.to_string()));
                        },
                    )?;
                }
                let esys_dir = Path::new(&paths.cfg.esys_dir);
                let props = config::esys_properties(esys_dir);
                let spec = esys::launch_spec(esys_dir, &props);
                let ver = esys::esys_version(esys_dir);
                let ver_disp = if ver.is_empty() {
                    "(unknown version)"
                } else {
                    ver.as_str()
                };
                let jv_disp = if java_ver > 0 {
                    java_ver.to_string()
                } else {
                    "?".to_string()
                };
                send_bg(
                    &tx,
                    &ctx,
                    BgMsg::Log(format!(
                        "E-Sys {ver_disp}, Java {jv_disp}; launch recipe: {}",
                        spec.source
                    )),
                );
                let mut child = esys::launch(&paths, None)?;
                let pid = child.id();
                send_bg(
                    &tx,
                    &ctx,
                    BgMsg::Log(format!(
                        "E-Sys started with Open CAFD Map (pid {pid}). Labels apply when you open a CAFD; \
                         one without a definition yet is labelled within seconds. Logs: {} (esys.log, agent.log)",
                        paths.logs.display()
                    )),
                );
                send_bg(&tx, &ctx, BgMsg::EsysLaunchReady);

                for _ in 0..90 {
                    match child.try_wait() {
                        Ok(Some(status)) => {
                            if status.success() {
                                send_bg(&tx, &ctx, BgMsg::Log("E-Sys closed.".to_string()));
                            } else {
                                let code = status.code().unwrap_or(-1);
                                send_bg(
                                    &tx,
                                    &ctx,
                                    BgMsg::Log(format!(
                                        "E-Sys stopped during startup (exit {code}). Last lines of esys.log:"
                                    )),
                                );
                                for line in esys::log_tail(&paths, 15) {
                                    send_bg(&tx, &ctx, BgMsg::Log(format!("    {line}")));
                                }
                            }
                            break;
                        }
                        Ok(None) => thread::sleep(Duration::from_secs(1)),
                        Err(_) => break,
                    }
                }
                Ok(())
            })();
            if let Err(e) = run {
                send_bg(&tx, &ctx, BgMsg::Log(format!("FAILED: {e}")));
                send_bg(&tx, &ctx, BgMsg::EsysLaunchReady);
            }
        });
    }

    fn start_backup_editor(&mut self) {
        self.save_settings(true);
        match std::env::current_exe() {
            Ok(exe) => match Command::new(exe)
                .arg("backup-editor")
                .current_dir(&self.root)
                .spawn()
            {
                Ok(_) => self.write_log("BimmerCode Backup Editor started."),
                Err(e) => {
                    self.modal = Some(Modal::Error {
                        title: self.t("BimmerCode Backup Editor"),
                        body: format!("Failed to start BimmerCode Backup Editor:\n{e}"),
                    });
                }
            },
            Err(e) => {
                self.modal = Some(Modal::Error {
                    title: self.t("BimmerCode Backup Editor"),
                    body: format!("Could not locate OpenLauncher executable:\n{e}"),
                });
            }
        }
    }

    fn make_shortcut(&mut self) {
        let exe = match std::env::current_exe() {
            Ok(p) => p,
            Err(e) => {
                self.modal = Some(Modal::Error {
                    title: self.t("Desktop shortcut"),
                    body: format!("Could not locate executable: {e}"),
                });
                return;
            }
        };
        let ico = self.root.join("assets").join("openlauncher.ico");
        let ps = "$d=[Environment]::GetFolderPath('Desktop'); \
                  $s=(New-Object -ComObject WScript.Shell).CreateShortcut((Join-Path $d 'OpenLauncher.lnk')); \
                  $s.TargetPath=$env:OCM_T; \
                  $s.WorkingDirectory=$env:OCM_W; \
                  $s.IconLocation=$env:OCM_I; \
                  $s.Description='OpenLauncher - Open CAFD Map'; \
                  $s.Save(); \
                  Write-Output (Join-Path $d 'OpenLauncher.lnk')";

        let mut cmd = Command::new("powershell");
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", ps])
            .env("OCM_T", exe.as_os_str())
            .env("OCM_W", self.root.as_os_str())
            .env("OCM_I", ico.as_os_str())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(esys::NO_WINDOW);
        }
        match cmd.output() {
            Ok(out) if out.status.success() => {
                let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
                self.write_log(format!("Shortcut created: {path}"));
            }
            Ok(out) => {
                let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                self.modal = Some(Modal::Error {
                    title: self.t("Desktop shortcut"),
                    body: if err.is_empty() {
                        "could not create the shortcut".to_string()
                    } else {
                        err
                    },
                });
            }
            Err(e) => {
                self.modal = Some(Modal::Error {
                    title: self.t("Desktop shortcut"),
                    body: format!("could not create the shortcut: {e}"),
                });
            }
        }
    }

    fn open_dir(&mut self, dir: &Path) {
        let _ = fs::create_dir_all(dir);
        if let Err(e) = open::that(dir) {
            self.write_log(format!("ERROR: could not open {}: {e}", dir.display()));
        }
    }

    fn open_url(&mut self, url: &str) {
        if let Err(e) = open::that(url) {
            self.write_log(format!("ERROR: could not open {url}: {e}"));
        }
    }

    // ------------------------------------------------------------------ UI rendering

    fn ui_sidebar(&mut self, ctx: &egui::Context) {
        let side_frame = Frame::new()
            .fill(theme::SIDE)
            .stroke(Stroke::NONE)
            .inner_margin(Margin::ZERO);

        egui::SidePanel::left("sidebar")
            .exact_width(236.0)
            .resizable(false)
            .frame(side_frame)
            .show(ctx, |ui| {
                // Draw subtle 1px right divider line
                let rect = ui.max_rect();
                ui.painter().line_segment(
                    [rect.right_top(), rect.right_bottom()],
                    Stroke::new(1.0_f32, theme::BORDER),
                );

                // Pinned bottom footer
                let footer_frame = Frame::new()
                    .fill(theme::SIDE)
                    .inner_margin(Margin {
                        left: 18,
                        right: 18,
                        top: 10,
                        bottom: 14,
                    });
                egui::TopBottomPanel::bottom("sidebar_footer")
                    .frame(footer_frame)
                    .show_separator_line(false)
                    .show_inside(ui, |ui| {
                        ui.label(RichText::new("OpenLauncher").color(theme::TEXT).strong().size(12.5));
                        ui.label(
                            RichText::new(self.t("Part of the Open CAFD Map project"))
                                .color(theme::MUTED)
                                .size(11.5),
                        );
                        ui.add_space(6.0);

                        if self.sidebar_link(ui, self.github_tex.clone(), updater::UPDATE_REPO) {
                            self.open_url(REPO_URL);
                        }
                        if self.sidebar_link(ui, None, "Issues") {
                            self.open_url(ISSUES_URL);
                        }
                        if self.sidebar_link(ui, None, "Discussions") {
                            self.open_url(DISCUSSIONS_URL);
                        }
                        let kofi_lbl = self.t("Top up my gas tank on Ko-fi?");
                        if self.sidebar_link(ui, self.kofi_tex.clone(), &kofi_lbl) {
                            self.open_url(KOFI_URL);
                        }

                        ui.add_space(8.0);
                        let shortcut_lbl = self.t("Desktop shortcut");
                        if ui
                            .add_sized(
                                [ui.available_width(), 28.0],
                                theme::secondary_button(&shortcut_lbl),
                            )
                            .clicked()
                        {
                            self.make_shortcut();
                        }

                        ui.add_space(10.0);
                        ui.label(
                            RichText::new(self.t(
                                "OpenLauncher is free. If you paid for it, ask for a refund and download the verified release from GitHub.",
                            ))
                            .color(theme::FAINT)
                            .size(11.0),
                        );
                    });

                // Brand header + navigation buttons
                Frame::new()
                    .fill(theme::SIDE)
                    .inner_margin(Margin {
                        left: 18,
                        right: 18,
                        top: 22,
                        bottom: 18,
                    })
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            if let Some(tex) = &self.logo_tex {
                                ui.image((tex.id(), Vec2::new(40.0, 40.0)));
                                ui.add_space(6.0);
                            }
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new("OpenLauncher")
                                        .color(theme::TEXT)
                                        .strong()
                                        .size(16.0),
                                );
                                let ver_text = if self.version_tag.is_empty() {
                                    self.t("source checkout")
                                } else {
                                    self.version_tag.clone()
                                };
                                ui.label(RichText::new(ver_text).color(theme::MUTED).size(12.0));
                            });
                        });
                    });

                Frame::new()
                    .fill(theme::SIDE)
                    .inner_margin(Margin::symmetric(10, 0))
                    .show(ui, |ui| {
                        let nav_items = [
                            (Page::Home, "⌂   Home"),
                            (Page::Settings, "⚙   Settings"),
                            (Page::Activity, "≡   Activity"),
                        ];
                        for (pg, label) in nav_items {
                            let active = self.page == pg;
                            let text = self.t(label);
                            let btn = theme::nav_button(&text, active)
                                .min_size(Vec2::new(ui.available_width(), 36.0));
                            if ui.add(btn).clicked() {
                                self.page = pg;
                            }
                            ui.add_space(2.0);
                        }
                    });
            });
    }

    fn sidebar_link(
        &self,
        ui: &mut egui::Ui,
        icon: Option<TextureHandle>,
        label: &str,
    ) -> bool {
        let mut clicked = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if let Some(tex) = &icon {
                let img_resp = ui.add(
                    egui::Image::new((tex.id(), Vec2::new(14.0, 14.0))).sense(Sense::click()),
                );
                if img_resp.clicked() {
                    clicked = true;
                }
            }
            let resp = ui.add(
                egui::Label::new(RichText::new(label).color(theme::MUTED).size(12.0))
                    .sense(Sense::click()),
            );
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                ui.painter().line_segment(
                    [resp.rect.left_bottom(), resp.rect.right_bottom()],
                    Stroke::new(1.0_f32, theme::ACCENT_HI),
                );
            }
            if resp.clicked() {
                clicked = true;
            }
        });
        clicked
    }

    fn ui_header_and_progress(&self, ui: &mut egui::Ui) {
        let (title_key, sub_key) = match self.page {
            Page::Home => ("Home", "Start E-Sys, build definitions, stay up to date"),
            Page::Settings => ("Settings", "Paths and options, saved to config.json"),
            Page::Activity => ("Activity", "Everything OpenLauncher did this session"),
        };
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(self.t(title_key))
                    .color(theme::TEXT)
                    .strong()
                    .size(22.0),
            );
            ui.add_space(8.0);
            ui.label(
                RichText::new(self.t(sub_key))
                    .color(theme::MUTED)
                    .size(13.0),
            );
        });

        ui.add_space(8.0);
        // Fixed 3px busy bar slot (never shifts layout)
        let (bar_rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 3.0), Sense::hover());
        if self.busy || self.esys_launching {
            ui.painter().rect_filled(bar_rect, CornerRadius::same(1), theme::CARD);
            let t = ui.input(|i| i.time) as f32;
            let cycle = (t * 0.85).fract();
            let seg_w = bar_rect.width() * 0.28;
            let travel = bar_rect.width() + seg_w;
            let x0 = (bar_rect.left() - seg_w + cycle * travel).max(bar_rect.left());
            let x1 = (bar_rect.left() + cycle * travel).min(bar_rect.right());
            if x1 > x0 {
                let active_rect = egui::Rect::from_min_max(
                    egui::pos2(x0, bar_rect.top()),
                    egui::pos2(x1, bar_rect.bottom()),
                );
                ui.painter()
                    .rect_filled(active_rect, CornerRadius::same(1), theme::ACCENT);
            }
            ui.ctx().request_repaint_after(Duration::from_millis(33));
        }
        ui.add_space(10.0);
    }

    fn ui_home(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                self.ui_home_hero(ui, ctx);
                ui.add_space(14.0);
                self.ui_home_status_cards(ui);
                ui.add_space(14.0);
                self.ui_home_defs_and_updates(ui, ctx);
                ui.add_space(14.0);
                self.ui_home_folders_bar(ui);
                ui.add_space(12.0);
            });
    }

    fn ui_home_hero(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let card_w = ui.available_width();
        let inner_w = (card_w - 44.0).max(200.0);
        theme::card_frame()
            .inner_margin(Margin::symmetric(22, 18))
            .show(ui, |ui| {
                ui.set_width(inner_w);
                ui.set_max_width(inner_w);
                ui.horizontal_top(|ui| {
                    let right_w = if self.esys_info.is_empty() {
                        0.0
                    } else {
                        170.0_f32.min(inner_w * 0.34)
                    };
                    let left_w = (inner_w - right_w - if right_w > 0.0 { 12.0 } else { 0.0 }).max(140.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(left_w, 0.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_max_width(left_w);
                            ui.label(
                                RichText::new(self.t("Launch"))
                                    .color(theme::TEXT)
                                    .strong()
                                    .size(15.5),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&self.launch_sub)
                                        .color(theme::MUTED)
                                        .size(13.0),
                                )
                                .wrap(),
                            );
                        },
                    );
                    if right_w > 0.0 {
                        ui.add_space(12.0);
                        ui.allocate_ui_with_layout(
                            Vec2::new(right_w, 0.0),
                            Layout::top_down(Align::Max),
                            |ui| {
                                ui.set_max_width(right_w);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&self.esys_info)
                                            .color(theme::MUTED)
                                            .size(12.5),
                                    )
                                    .wrap(),
                                );
                            },
                        );
                    }
                });

                ui.add_space(12.0);

                // Action buttons row (wraps cleanly on narrow windows)
                ui.horizontal_wrapped(|ui| {
                    let start_lbl = if self.cfg.launch_clean {
                        self.t("▶  Start E-Sys (clean boot)")
                    } else {
                        self.t("▶  Start E-Sys")
                    };
                    let can_start = !self.busy && !self.esys_launching;
                    let start_resp = ui.add_enabled(
                        can_start,
                        theme::hero_button(&start_lbl).min_size(Vec2::new(200.0, 44.0)),
                    );
                    if start_resp.clicked() {
                        self.request_start_esys(ctx);
                    }

                    ui.add_space(4.0);
                    let bc_lbl = self.t("BimmerCode Backup Editor");
                    if ui
                        .add(theme::secondary_button(&bc_lbl).min_size(Vec2::new(200.0, 44.0)))
                        .clicked()
                    {
                        self.start_backup_editor();
                    }
                });

                ui.add_space(12.0);

                // Launch options toggle + live summary
                ui.horizontal_wrapped(|ui| {
                    let opts_lbl = if self.launch_opts_open {
                        self.t("⚙  Launch options  ▾").replace('▾', "▴")
                    } else {
                        self.t("⚙  Launch options  ▾")
                    };
                    if ui
                        .add(
                            egui::Button::new(RichText::new(opts_lbl).color(theme::TEXT).size(12.5))
                                .fill(theme::CARD2)
                                .stroke(Stroke::new(1.0_f32, theme::BORDER))
                                .corner_radius(CornerRadius::same(4)),
                        )
                        .clicked()
                    {
                        self.launch_opts_open = !self.launch_opts_open;
                    }

                    ui.add_space(6.0);
                    if self.cfg.launch_clean {
                        ui.label(
                            RichText::new(
                                self.t("Clean boot: E-Sys.bat as it is, no OpenLauncher features"),
                            )
                            .color(theme::WARN)
                            .size(12.5),
                        );
                    } else {
                        let off = esys::options_off(&self.cfg);
                        if !off.is_empty() {
                            let joined = off
                                .iter()
                                .map(|s| self.t(s))
                                .collect::<Vec<_>>()
                                .join(", ");
                            let summary = format!("{}{}", self.t("Off: "), joined);
                            ui.label(RichText::new(summary).color(theme::WARN).size(12.5));
                        } else {
                            ui.label(
                                RichText::new(self.t("All features on"))
                                    .color(theme::MUTED)
                                    .size(12.5),
                            );
                        }
                    }
                });

                // Inline launch options panel when expanded
                if self.launch_opts_open {
                    ui.add_space(8.0);
                    Frame::new()
                        .fill(theme::CARD2)
                        .stroke(Stroke::new(1.0_f32, theme::BORDER))
                        .inner_margin(Margin::same(12))
                        .corner_radius(CornerRadius::same(4))
                        .show(ui, |ui| {
                            let clean = self.cfg.launch_clean;
                            let labels_on = self.cfg.launch_labels;
                            let tr = self.tr;

                            let mut changed: Option<(&'static str, bool)> = None;

                            for &(key, label, help) in esys::LAUNCH_OPTIONS {
                                let disabled = clean || (key == "launch_on_demand" && !labels_on);
                                let lbl = tr.tr(label);
                                let hlp = tr.tr(help);
                                let val_ref = match key {
                                    "launch_labels" => &mut self.cfg.launch_labels,
                                    "launch_on_demand" => &mut self.cfg.launch_on_demand,
                                    "launch_tools" => &mut self.cfg.launch_tools,
                                    "launch_backup" => &mut self.cfg.launch_backup,
                                    _ => continue,
                                };
                                ui.add_enabled_ui(!disabled, |ui| {
                                    ui.horizontal_wrapped(|ui| {
                                        if ui
                                            .checkbox(val_ref, RichText::new(lbl.as_ref()).strong())
                                            .changed()
                                        {
                                            changed = Some((label, *val_ref));
                                        }
                                        ui.label(
                                            RichText::new(format!("–  {hlp}"))
                                                .color(theme::MUTED)
                                                .size(12.0),
                                        );
                                    });
                                });
                            }

                            ui.separator();

                            let clean_lbl = self.t("Clean boot");
                            ui.horizontal_wrapped(|ui| {
                                if ui
                                    .checkbox(
                                        &mut self.cfg.launch_clean,
                                        RichText::new(format!("{clean_lbl} (troubleshooting)")).strong(),
                                    )
                                    .changed()
                                {
                                    changed = Some(("Clean boot", self.cfg.launch_clean));
                                }
                                ui.label(
                                    RichText::new(
                                        "–  start your E-Sys.bat as it is, no OpenLauncher features",
                                    )
                                    .color(theme::MUTED)
                                    .size(12.0),
                                );
                            });

                            ui.add_space(6.0);
                            let all_on_lbl = self.t("Turn all features on");
                            if ui.add(theme::secondary_button(&all_on_lbl)).clicked() {
                                self.all_launch_options_on();
                            }

                            if let Some((label, on)) = changed {
                                self.save_launch_option(label, on);
                            }
                        });
                }
            });
    }

    fn ui_home_status_cards(&self, ui: &mut egui::Ui) {
        let titles = [
            (self.t("E-SYS"), &self.stat_esys),
            (self.t("PSDZDATA"), &self.stat_psdz),
            (self.t("E-SYS LABELS"), &self.stat_defs),
            (self.t("BACKUP EDITOR"), &self.stat_db),
        ];
        let avail_w = ui.available_width();
        let gap = 10.0_f32;
        let render_card = |ui: &mut egui::Ui, card_w: f32, title: &str, card: &StatCard| {
            let inner_w = (card_w - 32.0).max(80.0);
            ui.allocate_ui_with_layout(
                Vec2::new(card_w, 0.0),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_width(card_w);
                    ui.set_max_width(card_w);
                    theme::card_frame()
                        .inner_margin(Margin::symmetric(16, 12))
                        .show(ui, |ui| {
                            ui.set_width(inner_w);
                            ui.set_max_width(inner_w);
                            ui.set_min_height(68.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(title).color(theme::MUTED).size(11.5),
                                )
                                .truncate(),
                            );
                            ui.add_space(2.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&card.value)
                                        .color(theme::TEXT)
                                        .strong()
                                        .size(17.0),
                                )
                                .truncate(),
                            )
                            .on_hover_text(&card.value);
                            let col = card.level.unwrap_or(StatLevel::Muted).color();
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&card.detail).color(col).size(12.0),
                                )
                                .truncate(),
                            )
                            .on_hover_text(&card.detail);
                        });
                },
            );
        };

        if avail_w >= 620.0 {
            let card_w = ((avail_w - 3.0 * gap) / 4.0).floor().max(120.0);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for (title, card) in &titles {
                    render_card(ui, card_w, title, card);
                }
            });
        } else {
            let card_w = ((avail_w - gap) / 2.0).floor().max(120.0);
            for row in titles.chunks(2) {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for (title, card) in row {
                        render_card(ui, card_w, title, card);
                    }
                });
                ui.add_space(gap);
            }
        }
    }

    fn ui_home_defs_and_updates(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let mut clicked_step: Option<&'static str> = None;
        let mut clicked_update_defs = false;
        let mut clicked_launcher = false;
        let mut clicked_force = false;
        let mut clicked_preview_toggle = false;

        let avail_w = ui.available_width();
        let gap = 14.0_f32;
        let two_cols = avail_w >= 650.0;
        let col_w = if two_cols {
            ((avail_w - gap) / 2.0).floor().max(260.0)
        } else {
            avail_w.max(260.0)
        };

        if two_cols && (col_w - self.last_defs_updates_col_w).abs() > 2.0 {
            self.last_defs_updates_col_w = col_w;
            self.defs_updates_height = 195.0;
        }
        let target_min_h = if two_cols {
            self.defs_updates_height
        } else {
            0.0
        };

        let render_defs = |app: &LauncherApp,
                           ui: &mut egui::Ui,
                           col_w: f32,
                           min_h: f32,
                           clicked_step: &mut Option<&'static str>|
         -> f32 {
            let inner_w = (col_w - 32.0).max(160.0);
            let mut content_h = 0.0_f32;
            ui.allocate_ui_with_layout(
                Vec2::new(col_w, 0.0),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_width(col_w);
                    ui.set_max_width(col_w);
                    theme::card_frame().show(ui, |ui| {
                        ui.set_width(inner_w);
                        ui.set_max_width(inner_w);
                        if min_h > 0.0 {
                            ui.set_min_height(min_h);
                        }
                        let top_y = ui.cursor().top();
                        ui.label(
                            RichText::new(app.t("Definitions"))
                                .color(theme::TEXT)
                                .strong()
                                .size(15.5),
                        );
                        ui.add_space(10.0);

                        let btn_w = 168.0_f32.min((inner_w * 0.48).max(128.0));
                        let tip_w = (inner_w - btn_w - 14.0).max(80.0);
                        let rows = [
                            (
                                "Build definitions",
                                "build",
                                "Not needed: E-Sys and the BC Backup Editor build on demand",
                            ),
                            ("Apply names", "names", "After editing names"),
                            ("Check contributions", "check", "Before you contribute"),
                        ];
                        for (btn_key, step, tip_key) in rows {
                            ui.horizontal_top(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                let lbl = app.t(btn_key);
                                if ui
                                    .add_enabled(
                                        !app.busy,
                                        theme::secondary_button(&lbl)
                                            .min_size(Vec2::new(btn_w, 32.0)),
                                    )
                                    .clicked()
                                {
                                    *clicked_step = Some(step);
                                }
                                ui.allocate_ui_with_layout(
                                    Vec2::new(tip_w, 0.0),
                                    Layout::top_down(Align::Min),
                                    |ui| {
                                        ui.set_max_width(tip_w);
                                        ui.add_space(4.0);
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(app.t(tip_key))
                                                    .color(theme::MUTED)
                                                    .size(12.0),
                                            )
                                            .wrap(),
                                        );
                                    },
                                );
                            });
                            ui.add_space(6.0);
                        }
                        content_h = ui.cursor().top() - top_y;
                    });
                },
            );
            content_h
        };

        let render_updates = |app: &LauncherApp,
                              ui: &mut egui::Ui,
                              col_w: f32,
                              min_h: f32,
                              clicked_update_defs: &mut bool,
                              clicked_launcher: &mut bool,
                              clicked_force: &mut bool,
                              clicked_preview_toggle: &mut bool|
         -> f32 {
            let inner_w = (col_w - 32.0).max(160.0);
            let mut content_h = 0.0_f32;
            ui.allocate_ui_with_layout(
                Vec2::new(col_w, 0.0),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_width(col_w);
                    ui.set_max_width(col_w);
                    theme::card_frame().show(ui, |ui| {
                        ui.set_width(inner_w);
                        ui.set_max_width(inner_w);
                        if min_h > 0.0 {
                            ui.set_min_height(min_h);
                        }
                        let top_y = ui.cursor().top();
                        ui.label(
                            RichText::new(app.t("Updates"))
                                .color(theme::TEXT)
                                .strong()
                                .size(15.5),
                        );
                        ui.add_space(8.0);

                        // Row 1: DEFINITIONS (NAMES)
                        ui.label(
                            RichText::new(app.t("DEFINITIONS (NAMES)"))
                                .color(theme::MUTED)
                                .size(11.5),
                        );
                        ui.add_space(2.0);
                        let primary_btn_w = 178.0_f32.min((inner_w * 0.52).max(138.0));
                        let ver_w = (inner_w - primary_btn_w - 14.0).max(80.0);
                        ui.horizontal_top(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            let btn_key = match app.defs_state {
                                UpdateState::Check => "Check for updates",
                                UpdateState::Available => "Update now",
                                UpdateState::Current => "Definitions up to date",
                                UpdateState::Busy => "Working...",
                            };
                            let btn_lbl = app.t(btn_key);
                            let enabled = !app.busy && app.defs_state != UpdateState::Busy;
                            let btn = if app.defs_state == UpdateState::Available {
                                theme::accent_button(&btn_lbl)
                                    .min_size(Vec2::new(primary_btn_w, 32.0))
                            } else {
                                theme::secondary_button(&btn_lbl)
                                    .min_size(Vec2::new(primary_btn_w, 32.0))
                            };
                            if ui.add_enabled(enabled, btn).clicked() {
                                *clicked_update_defs = true;
                            }
                            let ver_text = match &app.defs_available {
                                Some(avail) if avail != &app.defs_installed => app.t(&format!(
                                    "Installed {}\nAvailable {avail}",
                                    app.defs_installed
                                )),
                                _ => app.t(&format!("Installed {}", app.defs_installed)),
                            };
                            ui.allocate_ui_with_layout(
                                Vec2::new(ver_w, 0.0),
                                Layout::top_down(Align::Min),
                                |ui| {
                                    ui.set_max_width(ver_w);
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(ver_text)
                                                .color(theme::MUTED)
                                                .size(12.0),
                                        )
                                        .wrap(),
                                    );
                                },
                            );
                        });

                        ui.add_space(10.0);

                        // Row 2: LAUNCHER
                        ui.label(
                            RichText::new(app.t("LAUNCHER"))
                                .color(theme::MUTED)
                                .size(11.5),
                        );
                        ui.add_space(2.0);
                        let l_enabled = !app.busy
                            && !matches!(
                                app.launcher_state,
                                LauncherState::Busy | LauncherState::Blocked
                            );
                        ui.horizontal_wrapped(|ui| {
                            let btn_key = match app.launcher_state {
                                LauncherState::Check => "Check for launcher update",
                                LauncherState::Available => "Update launcher",
                                LauncherState::Current => "Launcher up to date",
                                LauncherState::Busy => "Working...",
                                LauncherState::Blocked => "Launcher updates off",
                            };
                            let btn_lbl = app.t(btn_key);
                            let btn = if app.launcher_state == LauncherState::Available {
                                theme::accent_button(&btn_lbl)
                                    .min_size(Vec2::new(primary_btn_w, 32.0))
                            } else {
                                theme::secondary_button(&btn_lbl)
                                    .min_size(Vec2::new(primary_btn_w, 32.0))
                            };
                            if ui.add_enabled(l_enabled, btn).clicked() {
                                *clicked_launcher = true;
                            }
                            if app.is_git_clone {
                                let force_lbl = app.t("Force update");
                                if ui
                                    .add_enabled(
                                        l_enabled,
                                        theme::secondary_button(&force_lbl)
                                            .min_size(Vec2::new(0.0, 32.0)),
                                    )
                                    .clicked()
                                {
                                    *clicked_force = true;
                                }
                            }
                        });

                        ui.add_space(4.0);
                        let launcher_desc = app.format_launcher_label();
                        ui.add(
                            egui::Label::new(
                                RichText::new(launcher_desc)
                                    .color(theme::MUTED)
                                    .size(11.5),
                            )
                            .wrap(),
                        );

                        ui.add_space(8.0);
                        let updater_btn_lbl = "Open Updater...";
                        let updater_note =
                            "Choose Stable, Pre-Release, or Source checkout (rust-test)";
                        let updater_btn_w = 136.0_f32;
                        let note_w = inner_w - updater_btn_w - 14.0;
                        if note_w >= 130.0 {
                            ui.horizontal_top(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                if ui
                                    .add(
                                        theme::secondary_button(updater_btn_lbl)
                                            .min_size(Vec2::new(updater_btn_w, 28.0)),
                                    )
                                    .clicked()
                                {
                                    *clicked_preview_toggle = true;
                                }
                                ui.allocate_ui_with_layout(
                                    Vec2::new(note_w, 0.0),
                                    Layout::top_down(Align::Min),
                                    |ui| {
                                        ui.set_max_width(note_w);
                                        ui.add_space(2.0);
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(updater_note)
                                                    .color(theme::MUTED)
                                                    .size(11.5),
                                            )
                                            .wrap(),
                                        );
                                    },
                                );
                            });
                        } else {
                            if ui.add(theme::secondary_button(updater_btn_lbl)).clicked() {
                                *clicked_preview_toggle = true;
                            }
                            ui.add_space(4.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(updater_note)
                                        .color(theme::MUTED)
                                        .size(11.5),
                                )
                                .wrap(),
                            );
                        }
                        content_h = ui.cursor().top() - top_y;
                    });
                },
            );
            content_h
        };

        if two_cols {
            let mut h_left = 0.0_f32;
            let mut h_right = 0.0_f32;
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                h_left = render_defs(self, ui, col_w, target_min_h, &mut clicked_step);
                h_right = render_updates(
                    self,
                    ui,
                    col_w,
                    target_min_h,
                    &mut clicked_update_defs,
                    &mut clicked_launcher,
                    &mut clicked_force,
                    &mut clicked_preview_toggle,
                );
            });
            let measured = h_left.max(h_right).max(195.0);
            if (measured - self.defs_updates_height).abs() > 1.0 {
                self.defs_updates_height = measured;
                ctx.request_repaint();
            }
        } else {
            let _ = render_defs(self, ui, col_w, 0.0, &mut clicked_step);
            ui.add_space(gap);
            let _ = render_updates(
                self,
                ui,
                col_w,
                0.0,
                &mut clicked_update_defs,
                &mut clicked_launcher,
                &mut clicked_force,
                &mut clicked_preview_toggle,
            );
        }

        if let Some(step) = clicked_step {
            self.request_step(ctx, step);
        }
        if clicked_update_defs {
            self.update_defs_clicked(ctx);
        }
        if clicked_launcher {
            self.launcher_clicked(ctx);
        }
        if clicked_force {
            self.force_launcher_update();
        }
        if clicked_preview_toggle {
            self.open_updater_window(ctx);
        }
    }

    fn format_launcher_label(&self) -> String {
        let mut text = if self.is_git_clone {
            if let Some(g) = &self.git_state {
                let mut s = format!(
                    "Installed launcher: git clone, {} @ {}     origin/{} @ {}",
                    g.branch, g.head, g.target, g.latest
                );
                if g.behind > 0 {
                    s.push_str(&format!(" ({} new commit(s))", g.behind));
                }
                let mut local = Vec::new();
                if g.dirty > 0 {
                    local.push(format!("{} edited file(s)", g.dirty));
                }
                if g.ahead > 0 {
                    local.push(format!("{} local commit(s)", g.ahead));
                }
                if !local.is_empty() {
                    s.push_str(&format!("     local: {}", local.join(", ")));
                }
                s
            } else {
                "Installed launcher: git clone".to_string()
            }
        } else {
            let cur = match &self.launcher_installed {
                Some(v) if !v.is_empty() => format!("v{v}"),
                _ => "source checkout".to_string(),
            };
            let mut s = format!("Installed launcher: {cur}");
            if self.launcher_state == LauncherState::Available {
                if let Some(avail) = &self.launcher_new {
                    s.push_str(&format!("     Available: v{avail}"));
                }
            }
            s
        };
        if let Some(why) = &self.launcher_blocker {
            text.push_str(&format!("     ({why})"));
        }
        text
    }

    fn ui_home_folders_bar(&mut self, ui: &mut egui::Ui) {
        let mut open_target: Option<PathBuf> = None;
        let mut make_lnk = false;
        let mut goto_activity = false;

        let card_w = ui.available_width();
        let inner_w = (card_w - 32.0).max(200.0);
        let shown = if self.last_log_line == "Ready." {
            self.t("Ready.")
        } else {
            self.last_log_line.clone()
        };

        theme::card_frame()
            .inner_margin(Margin::symmetric(16, 10))
            .show(ui, |ui| {
                ui.set_width(inner_w);
                ui.set_max_width(inner_w);
                if inner_w >= 640.0 {
                    ui.horizontal(|ui| {
                        let start_x = ui.cursor().left();
                        let ws_lbl = self.t("Workspace");
                        if ui.add(theme::secondary_button(&ws_lbl)).clicked() {
                            open_target = Some(self.paths.workspace.clone());
                        }
                        let names_lbl = self.t("Names");
                        if ui.add(theme::secondary_button(&names_lbl)).clicked() {
                            open_target = Some(self.paths.names.clone());
                        }
                        let logs_lbl = self.t("Logs");
                        if ui.add(theme::secondary_button(&logs_lbl)).clicked() {
                            open_target = Some(self.paths.logs.clone());
                        }
                        let lnk_lbl = self.t("Desktop shortcut");
                        if ui.add(theme::secondary_button(&lnk_lbl)).clicked() {
                            make_lnk = true;
                        }
                        let used = ui.cursor().left() - start_x;
                        let rem = (inner_w - used - 10.0).max(80.0);
                        ui.add_space(10.0);
                        ui.allocate_ui_with_layout(
                            Vec2::new(rem, 26.0),
                            Layout::right_to_left(Align::Center),
                            |ui| {
                                ui.set_max_width(rem);
                                let resp = ui.add(
                                    egui::Label::new(
                                        RichText::new(&shown).color(theme::MUTED).size(12.0),
                                    )
                                    .truncate()
                                    .sense(Sense::click()),
                                );
                                if resp.hovered() {
                                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                }
                                if resp.clicked() {
                                    goto_activity = true;
                                }
                                resp.on_hover_text(&shown);
                            },
                        );
                    });
                } else {
                    ui.horizontal_wrapped(|ui| {
                        let ws_lbl = self.t("Workspace");
                        if ui.add(theme::secondary_button(&ws_lbl)).clicked() {
                            open_target = Some(self.paths.workspace.clone());
                        }
                        let names_lbl = self.t("Names");
                        if ui.add(theme::secondary_button(&names_lbl)).clicked() {
                            open_target = Some(self.paths.names.clone());
                        }
                        let logs_lbl = self.t("Logs");
                        if ui.add(theme::secondary_button(&logs_lbl)).clicked() {
                            open_target = Some(self.paths.logs.clone());
                        }
                        let lnk_lbl = self.t("Desktop shortcut");
                        if ui.add(theme::secondary_button(&lnk_lbl)).clicked() {
                            make_lnk = true;
                        }
                    });
                    ui.add_space(4.0);
                    let resp = ui.add(
                        egui::Label::new(RichText::new(&shown).color(theme::MUTED).size(12.0))
                            .truncate()
                            .sense(Sense::click()),
                    );
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if resp.clicked() {
                        goto_activity = true;
                    }
                    resp.on_hover_text(&shown);
                }
            });

        if let Some(p) = open_target {
            self.open_dir(&p);
        }
        if make_lnk {
            self.make_shortcut();
        }
        if goto_activity {
            self.page = Page::Activity;
        }
    }

    // ------------------------------------------------------------------ Settings page

    fn settings_dirty(&self) -> bool {
        let cur = SettingsForm::from_cfg(&self.cfg, &self.targets);
        self.form.ui_language.trim() != cur.ui_language.trim()
            || self.form.esys_dir.trim() != cur.esys_dir.trim()
            || self.form.psdzdata_dir.trim() != cur.psdzdata_dir.trim()
            || targets::series_code(&self.form.series) != targets::series_code(&cur.series)
            || self.form.context.trim() != cur.context.trim()
            || esys::ui_scale_value(&self.form.esys_ui_scale)
                != esys::ui_scale_value(&cur.esys_ui_scale)
            || esys::esys_language_value(&self.form.esys_language)
                != esys::esys_language_value(&cur.esys_language)
            || self.form.workspace.trim() != cur.workspace.trim()
            || self.form.bimmercode_backups_dir.trim() != cur.bimmercode_backups_dir.trim()
            || self.form.cheat_sheets_dir.trim() != cur.cheat_sheets_dir.trim()
            || self.form.ista_db.trim() != cur.ista_db.trim()
            || self.form.export_all_versions != cur.export_all_versions
            || self.form.try_untested_esys != cur.try_untested_esys
            || self.form.experimental_java17 != cur.experimental_java17
    }

    fn ui_settings(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        self.refresh_ista_cache();

        // Floating sticky save bar pinned to the bottom of the Settings page so Save is always 1 click away
        let bar_frame = Frame::new()
            .fill(theme::CARD)
            .stroke(Stroke::new(1.0_f32, theme::BORDER))
            .inner_margin(Margin::symmetric(18, 10))
            .corner_radius(CornerRadius::same(4));
        let mut do_save = false;
        egui::TopBottomPanel::bottom("settings_save_bar")
            .frame(
                Frame::new()
                    .fill(theme::BG)
                    .inner_margin(Margin {
                        left: 0,
                        right: 0,
                        top: 10,
                        bottom: 0,
                    }),
            )
            .show_separator_line(false)
            .show_inside(ui, |ui| {
                bar_frame.show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let dirty = self.settings_dirty();
                    ui.horizontal(|ui| {
                        // Left: status indicator (green saved pill, amber unsaved badge, or muted hint)
                        let recently_saved = self
                            .settings_saved_at
                            .is_some_and(|t| t.elapsed() < Duration::from_secs(4));
                        if !recently_saved {
                            self.settings_saved_at = None;
                        }
                        if recently_saved && !dirty {
                            Frame::new()
                                .fill(Color32::from_rgb(0x16, 0x2b, 0x22))
                                .stroke(Stroke::new(1.0_f32, theme::OK))
                                .inner_margin(Margin::symmetric(10, 5))
                                .corner_radius(CornerRadius::same(4))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new("✓  Settings saved to config.json")
                                            .color(theme::OK)
                                            .strong()
                                            .size(12.5),
                                    );
                                });
                            ctx.request_repaint_after(Duration::from_millis(250));
                        } else if dirty {
                            Frame::new()
                                .fill(Color32::from_rgb(0x2b, 0x22, 0x12))
                                .stroke(Stroke::new(1.0_f32, theme::WARN))
                                .inner_margin(Margin::symmetric(10, 5))
                                .corner_radius(CornerRadius::same(4))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new("●  Unsaved changes")
                                            .color(theme::WARN)
                                            .strong()
                                            .size(12.5),
                                    );
                                });
                        } else {
                            ui.label(
                                RichText::new("Settings are saved to config.json")
                                    .color(theme::FAINT)
                                    .size(12.0),
                            );
                        }

                        // Right: floating Save settings button
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let save_lbl = self.t("Save settings");
                            if ui
                                .add(
                                    theme::accent_button(&save_lbl)
                                        .min_size(Vec2::new(148.0, 34.0)),
                                )
                                .clicked()
                            {
                                do_save = true;
                            }
                        });
                    });
                });
            });

        if do_save {
            self.save_settings(false);
            let raw_title = if self.version_tag.is_empty() {
                "OpenLauncher - Open CAFD Map".to_string()
            } else {
                format!("OpenLauncher {} - Open CAFD Map", self.version_tag)
            };
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(self.t(&raw_title)));
        }

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                self.ui_settings_paths_card(ui);
                ui.add_space(14.0);
                self.ui_settings_chassis_card(ui);
                ui.add_space(14.0);
                self.ui_settings_options_card(ui);
                ui.add_space(14.0);
            });
    }

    fn ui_settings_paths_card(&mut self, ui: &mut egui::Ui) {
        theme::card_frame()
            .inner_margin(Margin::symmetric(22, 18))
            .show(ui, |ui| {
                ui.label(
                    RichText::new(self.t("Paths"))
                        .color(theme::TEXT)
                        .strong()
                        .size(15.5),
                );
                ui.add_space(10.0);

                let avail_w = ui.available_width();
                let label_w = 168.0_f32;
                let browse_w = 88.0_f32;
                let field_w = (avail_w - label_w - browse_w - 24.0).max(240.0);
                let browse_lbl = self.t("Browse");

                // 1. ui_language
                {
                    let label = self.t("OpenLauncher language");
                    let help = self.t("Save settings and restart OpenLauncher to switch languages");
                    settings_row_wrapper(
                        ui,
                        label_w,
                        field_w,
                        &label,
                        &help,
                        theme::MUTED,
                        |ui, w| {
                            let cur_name = UI_LANGUAGES
                                .iter()
                                .find(|(code, _)| *code == self.form.ui_language)
                                .map(|(_, name)| *name)
                                .unwrap_or("English");
                            egui::ComboBox::from_id_salt("set_ui_language")
                                .width(w)
                                .selected_text(cur_name)
                                .show_ui(ui, |ui| {
                                    for &(code, name) in UI_LANGUAGES {
                                        ui.selectable_value(
                                            &mut self.form.ui_language,
                                            code.to_string(),
                                            name,
                                        );
                                    }
                                });
                        },
                    );
                }

                // 2. esys_dir
                self.settings_dir_row(
                    ui,
                    label_w,
                    field_w,
                    browse_w,
                    &browse_lbl,
                    "E-Sys folder",
                    r"Contains E-Sys.bat, jre\ and lib\",
                    DirField::Esys,
                );

                // 3. psdzdata_dir
                self.settings_dir_row(
                    ui,
                    label_w,
                    field_w,
                    browse_w,
                    &browse_lbl,
                    "psdzdata folder",
                    "Empty = the one E-Sys is set up with",
                    DirField::Psdz,
                );

                // 4. series (main series selector)
                {
                    let label = self.t("Main series");
                    let help = self.t(
                        "Your car's main series (F030 for an F82). Value labels and their option codes are worked out for it; names don't depend on it. Not the E-Sys target: see the lookup below",
                    );
                    let targets_ref = &self.targets;
                    settings_row_wrapper(
                        ui,
                        label_w,
                        field_w,
                        &label,
                        &help,
                        theme::MUTED,
                        |ui, w| {
                            let cur_code = targets::series_code(&self.form.series);
                            let selected_text = if cur_code.is_empty() {
                                targets_ref.series_label("G020")
                            } else {
                                targets_ref.series_label(&cur_code)
                            };
                            egui::ComboBox::from_id_salt("set_series_presets")
                                .width(w)
                                .selected_text(selected_text)
                                .show_ui(ui, |ui| {
                                    if !cur_code.is_empty()
                                        && !targets::MAIN_SERIES.contains(&cur_code.as_str())
                                    {
                                        let custom_lbl = targets_ref.series_label(&cur_code);
                                        if ui.selectable_label(true, &custom_lbl).clicked() {
                                            self.form.series = custom_lbl;
                                        }
                                    }
                                    for &code in targets::MAIN_SERIES {
                                        let lbl = targets_ref.series_label(code);
                                        if ui.selectable_label(cur_code == code, &lbl).clicked() {
                                            self.form.series = lbl;
                                        }
                                    }
                                });
                        },
                    );
                }

                // 5. context
                {
                    let label = self.t("Reference vehicle");
                    let help = self.t("Shortens value labels to what matters for this vehicle class");
                    let contexts = &self.contexts_list;
                    settings_row_wrapper(
                        ui,
                        label_w,
                        field_w,
                        &label,
                        &help,
                        theme::MUTED,
                        |ui, w| {
                            egui::ComboBox::from_id_salt("set_context")
                                .width(w)
                                .selected_text(&self.form.context)
                                .show_ui(ui, |ui| {
                                    for c in contexts {
                                        ui.selectable_value(&mut self.form.context, c.clone(), c);
                                    }
                                });
                        },
                    );
                }

                // 6. esys_ui_scale (presets ComboBox + custom numeric edit)
                {
                    let label = self.t("E-Sys UI scale");
                    let help = self.t(
                        "Try 1 if E-Sys's window gets drawn over itself on a scaled display",
                    );
                    let tr = self.tr;
                    settings_row_wrapper(
                        ui,
                        label_w,
                        field_w,
                        &label,
                        &help,
                        theme::MUTED,
                        |ui, w| {
                            ui.horizontal(|ui| {
                                let combo_w = (w * 0.72).max(160.0);
                                let custom_w = (w - combo_w - 8.0).max(60.0);
                                let cur_lbl = tr
                                    .tr(&esys::ui_scale_label(&self.form.esys_ui_scale))
                                    .into_owned();
                                egui::ComboBox::from_id_salt("set_esys_ui_scale")
                                    .width(combo_w)
                                    .selected_text(cur_lbl)
                                    .show_ui(ui, |ui| {
                                        for &(val, lbl) in esys::UI_SCALES {
                                            let disp = tr.tr(lbl);
                                            ui.selectable_value(
                                                &mut self.form.esys_ui_scale,
                                                val.to_string(),
                                                disp.as_ref(),
                                            );
                                        }
                                    });
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.form.esys_ui_scale)
                                        .desired_width(custom_w)
                                        .margin(Margin::symmetric(8, 6))
                                        .vertical_align(Align::Center)
                                        .hint_text("auto"),
                                );
                            });
                        },
                    );
                }

                // 7. esys_language
                {
                    let label = self.t("E-Sys language");
                    let help = self.t(
                        "E-Sys's menus and messages, for E-Sys started by OpenLauncher",
                    );
                    let tr = self.tr;
                    settings_row_wrapper(
                        ui,
                        label_w,
                        field_w,
                        &label,
                        &help,
                        theme::MUTED,
                        |ui, w| {
                            let cur_lbl = tr
                                .tr(esys::esys_language_label(&self.form.esys_language))
                                .into_owned();
                            egui::ComboBox::from_id_salt("set_esys_language")
                                .width(w)
                                .selected_text(cur_lbl)
                                .show_ui(ui, |ui| {
                                    for &(val, lbl) in esys::ESYS_LANGUAGES {
                                        let disp = tr.tr(lbl);
                                        ui.selectable_value(
                                            &mut self.form.esys_language,
                                            val.to_string(),
                                            disp.as_ref(),
                                        );
                                    }
                                });
                        },
                    );
                }

                // 8. workspace
                self.settings_dir_row(
                    ui,
                    label_w,
                    field_w,
                    browse_w,
                    &browse_lbl,
                    "Workspace",
                    "DB, decrypted cache, definitions, logs (never committed)",
                    DirField::Workspace,
                );

                // 9. bimmercode_backups_dir
                self.settings_dir_row(
                    ui,
                    label_w,
                    field_w,
                    browse_w,
                    &browse_lbl,
                    "BimmerCode backups",
                    "Optional: folder with your .cod (iOS) or .dat (Android) backups",
                    DirField::BimmerCode,
                );

                // 10. cheat_sheets_dir
                self.settings_dir_row(
                    ui,
                    label_w,
                    field_w,
                    browse_w,
                    &browse_lbl,
                    "Cheat sheets",
                    "Optional: FDL cheat-sheet XMLs (imported locally only)",
                    DirField::CheatSheets,
                );

                // 11. ista_db (file picker + live colored status badge)
                {
                    let ista_color = match self.ista_cache_level {
                        "ok" => theme::OK,
                        "bad" => theme::BAD,
                        _ => theme::MUTED,
                    };
                    let label = self.t("ISTA DiagDocDb");
                    let status_text = self.t(&self.ista_cache_text);
                    ui.horizontal(|ui| {
                        ui.add_sized(
                            [label_w, 26.0],
                            egui::Label::new(RichText::new(&label).color(theme::TEXT).strong())
                                .wrap(),
                        );
                        ui.add_sized(
                            [field_w, 26.0],
                            egui::TextEdit::singleline(&mut self.form.ista_db),
                        );
                        if ui
                            .add_sized([browse_w, 26.0], theme::secondary_button(&browse_lbl))
                            .clicked()
                        {
                            let mut dlg = rfd::FileDialog::new()
                                .add_filter("SQLite", &["sqlite", "db"]);
                            if let Some(parent) = Path::new(&self.form.ista_db).parent() {
                                if parent.is_dir() {
                                    dlg = dlg.set_directory(parent);
                                }
                            }
                            if let Some(path) = dlg.pick_file() {
                                self.form.ista_db = path.to_string_lossy().into_owned();
                            }
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.add_space(label_w + 8.0);
                        ui.allocate_ui_with_layout(
                            Vec2::new(field_w, 0.0),
                            Layout::top_down(Align::Min),
                            |ui| {
                                ui.set_max_width(field_w);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&status_text).color(ista_color).size(12.0),
                                    )
                                    .wrap(),
                                );
                            },
                        );
                    });
                }
            });
    }

    #[allow(clippy::too_many_arguments)]
    fn settings_dir_row(
        &mut self,
        ui: &mut egui::Ui,
        label_w: f32,
        field_w: f32,
        browse_w: f32,
        browse_lbl: &str,
        label_key: &str,
        help_key: &str,
        which: DirField,
    ) {
        let label = self.t(label_key);
        let help = self.t(help_key);
        let val = match which {
            DirField::Esys => &mut self.form.esys_dir,
            DirField::Psdz => &mut self.form.psdzdata_dir,
            DirField::Workspace => &mut self.form.workspace,
            DirField::BimmerCode => &mut self.form.bimmercode_backups_dir,
            DirField::CheatSheets => &mut self.form.cheat_sheets_dir,
        };

        ui.horizontal(|ui| {
            ui.add_sized(
                [label_w, 26.0],
                egui::Label::new(RichText::new(&label).color(theme::TEXT).strong()).wrap(),
            );
            ui.add_sized([field_w, 26.0], egui::TextEdit::singleline(val));
            if ui
                .add_sized([browse_w, 26.0], theme::secondary_button(browse_lbl))
                .clicked()
            {
                let mut dlg = rfd::FileDialog::new();
                if !val.is_empty() && Path::new(val.as_str()).is_dir() {
                    dlg = dlg.set_directory(val.as_str());
                }
                if let Some(p) = dlg.pick_folder() {
                    *val = p.to_string_lossy().into_owned();
                }
            }
        });
        ui.horizontal(|ui| {
            ui.add_space(label_w + 8.0);
            ui.allocate_ui_with_layout(
                Vec2::new(field_w, 0.0),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_max_width(field_w);
                    ui.add(
                        egui::Label::new(RichText::new(&help).color(theme::MUTED).size(11.5))
                            .wrap(),
                    );
                },
            );
        });
        ui.add_space(6.0);
    }

    fn ui_settings_chassis_card(&mut self, ui: &mut egui::Ui) {
        theme::card_frame()
            .inner_margin(Margin::symmetric(22, 16))
            .show(ui, |ui| {
                ui.label(
                    RichText::new("Chassis lookup: main series and E-Sys connection target")
                        .color(theme::TEXT)
                        .strong()
                        .size(15.0),
                );
                ui.add_space(4.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(
                            "BMW gives every chassis two codes that often look alike. The main series (setting above) \
                             is what OpenLauncher works out value labels for. The E-Sys connection target is what you \
                             select when connecting in E-Sys, the start of the car's I-step.",
                        )
                        .color(theme::MUTED)
                        .size(12.0),
                    )
                    .wrap(),
                );
                ui.add_space(8.0);

                let inner_w = ui.available_width();
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let filter_w = 136.0_f32;
                    let combo_w = 120.0_f32;
                    let filter_resp = ui.add(
                        egui::TextEdit::singleline(&mut self.chassis_filter)
                            .desired_width(filter_w)
                            .margin(Margin::symmetric(8, 6))
                            .vertical_align(Align::Center)
                            .hint_text("Search (e.g. F82)"),
                    );
                    let q = self.chassis_filter.trim().to_ascii_uppercase();
                    if filter_resp.changed() && !q.is_empty() {
                        if let Some(exact) = self.chassis_list.iter().find(|c| *c == &q) {
                            self.selected_chassis = exact.clone();
                        }
                    }

                    let shown_sel = if self.selected_chassis.is_empty() {
                        "Chassis...".to_string()
                    } else {
                        self.selected_chassis.clone()
                    };
                    egui::ComboBox::from_id_salt("chassis_lookup_combo")
                        .width(combo_w)
                        .selected_text(shown_sel)
                        .show_ui(ui, |ui| {
                            for ch in &self.chassis_list {
                                if !q.is_empty() && !ch.contains(&q) {
                                    continue;
                                }
                                ui.selectable_value(&mut self.selected_chassis, ch.clone(), ch);
                            }
                        });

                    let info = if self.chassis_list.is_empty() {
                        "No chassis list yet: Check for updates brings data\\fa".to_string()
                    } else if self.selected_chassis.is_empty() {
                        "Choose your chassis code".to_string()
                    } else {
                        self.targets.explain(&self.selected_chassis)
                    };
                    let info_color = if self.selected_chassis.is_empty() {
                        theme::MUTED
                    } else {
                        theme::TEXT
                    };
                    let info_w = (inner_w - filter_w - combo_w - 40.0).max(120.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(info_w, 0.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_max_width(info_w);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(info).color(info_color).size(12.5),
                                )
                                .wrap(),
                            );
                        },
                    );
                });
            });
    }

    fn ui_settings_options_card(&mut self, ui: &mut egui::Ui) {
        theme::card_frame()
            .inner_margin(Margin::symmetric(22, 16))
            .show(ui, |ui| {
                ui.label(
                    RichText::new(self.t("Options"))
                        .color(theme::TEXT)
                        .strong()
                        .size(15.0),
                );
                ui.add_space(8.0);

                let export_lbl = self.t(
                    "Export every CAFD version (bigger; otherwise the newest 3 plus the versions in your BimmerCode backups)",
                );
                ui.checkbox(&mut self.form.export_all_versions, export_lbl);
                ui.add_space(4.0);
                let try_lbl = self.t(
                    "Try anyway: allow Cheat Sheet Apply on E-Sys versions OpenLauncher wasn't tested with (tested: 25.x)",
                );
                ui.checkbox(&mut self.form.try_untested_esys, try_lbl);
                ui.add_space(4.0);
                ui.checkbox(&mut self.form.experimental_java17, esys::EXPERIMENTAL_LABEL);
                ui.horizontal(|ui| {
                    ui.add_space(24.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(
                                "Starts E-Sys versions on Java 17 with OpenJDK's standalone Nashorn (downloaded once \
                                 from the Open CAFD Map repository when such an E-Sys is first started), Apply buttons \
                                 included. Tested on 26.04: labels, on-demand definitions, Cheat Sheet Apply, Build \
                                 definitions. Not yet: FA Helper, DTC and FA/SVT backup with a car.",
                            )
                            .color(theme::MUTED)
                            .size(11.5),
                        )
                        .wrap(),
                    );
                });
            });
    }

    // ------------------------------------------------------------------ Activity page

    fn ui_activity(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let mut open_logs = false;
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let open_lbl = self.t("Open logs folder");
                if ui.add(theme::secondary_button(&open_lbl)).clicked() {
                    open_logs = true;
                }
                let clear_lbl = self.t("Clear");
                if ui.add(theme::secondary_button(&clear_lbl)).clicked() {
                    self.log_lines.clear();
                }
                if ui.add(theme::secondary_button("Copy log")).clicked() {
                    let full: String = self
                        .log_lines
                        .iter()
                        .map(|l| l.text.as_str())
                        .collect::<Vec<_>>()
                        .join("\n");
                    ctx.copy_text(full);
                }
            });
        });
        if open_logs {
            let p = self.paths.logs.clone();
            self.open_dir(&p);
        }

        ui.add_space(8.0);

        Frame::new()
            .fill(theme::LOG)
            .stroke(Stroke::new(1.0_f32, theme::BORDER))
            .inner_margin(Margin::same(12))
            .corner_radius(CornerRadius::same(4))
            .show(ui, |ui| {
                let avail = ui.available_size();
                ui.set_min_size(avail);
                egui::ScrollArea::both()
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        for entry in &self.log_lines {
                            let color = match entry.kind {
                                LogKind::Err => theme::BAD,
                                LogKind::Head => theme::ACCENT_HI,
                                LogKind::Ok => theme::OK,
                                LogKind::Normal => Color32::from_rgb(0xd6, 0xd6, 0xdd),
                            };
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&entry.text).monospace().color(color),
                                )
                                .selectable(true),
                            );
                        }
                    });
            });
    }

    // ------------------------------------------------------------------ Updater window

    fn ui_updater_window(&mut self, ctx: &egui::Context) {
        if !self.updater_open {
            return;
        }

        let mut open = self.updater_open;
        let mut do_refresh_releases = false;
        let mut do_refresh_git = false;
        let mut do_git_pull = false;
        let mut do_git_force = false;
        let mut install_in_place: Option<updater::ReleaseInfo> = None;
        let mut download_to_dir: Option<(updater::ReleaseInfo, PathBuf)> = None;
        let mut open_url: Option<String> = None;

        // Subtle dimmed backdrop when no higher-priority modal is open
        if self.modal.is_none() {
            let screen = ctx.screen_rect();
            egui::Area::new(egui::Id::new("updater_backdrop"))
                .fixed_pos(screen.min)
                .order(egui::Order::Middle)
                .show(ctx, |ui| {
                    let _ = ui.allocate_rect(screen, Sense::click());
                    ui.painter()
                        .rect_filled(screen, 0.0, Color32::from_black_alpha(120));
                });
        }

        let win_w = (ctx.screen_rect().width() - 60.0).clamp(520.0, 720.0);
        let win_h = (ctx.screen_rect().height() - 60.0).clamp(420.0, 560.0);

        egui::Window::new(
            RichText::new("OpenLauncher Updater")
                .color(theme::TEXT)
                .strong(),
        )
        .id(egui::Id::new("openlauncher_updater_window"))
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .default_size([win_w, win_h])
        .min_size([500.0, 400.0])
        .order(egui::Order::Middle)
        .frame(
            Frame::new()
                .fill(theme::BG)
                .stroke(Stroke::new(1.0_f32, theme::BORDER))
                .inner_margin(Margin::same(18))
                .corner_radius(CornerRadius::same(6)),
        )
        .show(ctx, |ui| {
            let avail_w = ui.available_width();
            ui.set_max_width(avail_w);

            // Top bar: channel selector + Refresh
            ui.horizontal_wrapped(|ui| {
                let channels = [
                    (updater::ReleaseChannel::Stable, "Stable"),
                    (updater::ReleaseChannel::PreRelease, "Pre-Release"),
                    (updater::ReleaseChannel::SourceRustTest, "Source (rust-test)"),
                ];
                for (ch, label) in channels {
                    let selected = self.updater_channel == ch;
                    let btn = if selected {
                        theme::accent_button(label).min_size(Vec2::new(112.0, 30.0))
                    } else {
                        theme::secondary_button(label).min_size(Vec2::new(112.0, 30.0))
                    };
                    if ui.add(btn).clicked() {
                        self.updater_channel = ch;
                        if ch != updater::ReleaseChannel::SourceRustTest
                            && self.updater_releases.is_empty()
                            && !self.updater_loading
                        {
                            do_refresh_releases = true;
                        }
                    }
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let refresh_enabled = !self.updater_loading && !self.busy;
                    if ui
                        .add_enabled(
                            refresh_enabled,
                            theme::secondary_button("Refresh").min_size(Vec2::new(82.0, 30.0)),
                        )
                        .clicked()
                    {
                        if self.updater_channel == updater::ReleaseChannel::SourceRustTest {
                            do_refresh_git = true;
                        } else {
                            do_refresh_releases = true;
                        }
                    }
                });
            });

            ui.add_space(10.0);

            match self.updater_channel {
                updater::ReleaseChannel::Stable | updater::ReleaseChannel::PreRelease => {
                    let want_pre = self.updater_channel == updater::ReleaseChannel::PreRelease;
                    let filtered =
                        updater::filter_releases_by_channel(&self.updater_releases, want_pre);

                    // Ensure a valid selection exists in this channel
                    let current_sel_valid = self
                        .updater_selected_tag
                        .as_ref()
                        .is_some_and(|t| filtered.iter().any(|r| &r.tag_name == t));
                    if !current_sel_valid {
                        self.updater_selected_tag = filtered.first().map(|r| r.tag_name.clone());
                    }

                    if self.updater_loading {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(
                                RichText::new(format!(
                                    "Fetching releases from github.com/{} ...",
                                    updater::UPDATE_REPO
                                ))
                                .color(theme::MUTED),
                            );
                        });
                        ui.add_space(8.0);
                    } else if let Some(err) = &self.updater_error {
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!("Could not load releases: {err}"))
                                    .color(theme::BAD)
                                    .size(12.5),
                            )
                            .wrap(),
                        );
                        ui.add_space(8.0);
                    } else if filtered.is_empty() {
                        let kind = if want_pre { "pre-release" } else { "stable" };
                        theme::card_frame().show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(
                                RichText::new(format!(
                                    "No published {kind} releases found in github.com/{}.",
                                    updater::UPDATE_REPO
                                ))
                                .color(theme::MUTED),
                            );
                        });
                    } else {
                        // Scrollable release picker list
                        theme::card_frame()
                            .inner_margin(Margin::same(10))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                egui::ScrollArea::vertical()
                                    .id_salt("updater_release_list")
                                    .max_height(150.0)
                                    .auto_shrink([false, true])
                                    .show(ui, |ui| {
                                        for rel in &filtered {
                                            let is_sel = self.updater_selected_tag.as_deref()
                                                == Some(rel.tag_name.as_str());
                                            let zip_info = rel
                                                .find_asset("OpenCAFDMap.zip")
                                                .map(|a| {
                                                    format!(
                                                        "  ·  {:.1} MB",
                                                        a.size as f64 / (1024.0 * 1024.0)
                                                    )
                                                })
                                                .unwrap_or_default();
                                            let row_txt = format!(
                                                "{}   {}   ({}){}",
                                                rel.tag_name,
                                                if rel.name != rel.tag_name {
                                                    rel.name.as_str()
                                                } else {
                                                    ""
                                                },
                                                rel.published_date(),
                                                zip_info
                                            );
                                            if ui
                                                .selectable_label(
                                                    is_sel,
                                                    RichText::new(row_txt)
                                                        .color(if is_sel {
                                                            Color32::WHITE
                                                        } else {
                                                            theme::TEXT
                                                        })
                                                        .size(12.5),
                                                )
                                                .clicked()
                                            {
                                                self.updater_selected_tag =
                                                    Some(rel.tag_name.clone());
                                            }
                                        }
                                    });
                            });

                        ui.add_space(10.0);

                        // Selected release details & release notes
                        if let Some(sel) = self
                            .updater_selected_tag
                            .as_deref()
                            .and_then(|t| filtered.iter().find(|r| r.tag_name == t))
                            .cloned()
                        {
                            theme::card_frame()
                                .inner_margin(Margin::same(14))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(
                                            RichText::new(&sel.name)
                                                .color(theme::TEXT)
                                                .strong()
                                                .size(14.5),
                                        );
                                        let badge_col = if sel.prerelease {
                                            theme::WARN
                                        } else {
                                            theme::OK
                                        };
                                        let badge_txt = if sel.prerelease {
                                            "Pre-Release"
                                        } else {
                                            "Stable"
                                        };
                                        ui.label(
                                            RichText::new(format!(
                                                "[{badge_txt} · {}]",
                                                sel.published_date()
                                            ))
                                            .color(badge_col)
                                            .size(12.0),
                                        );
                                        if ui
                                            .add(theme::secondary_button("Open on GitHub"))
                                            .clicked()
                                        {
                                            open_url = Some(sel.html_url.clone());
                                        }
                                    });

                                    ui.add_space(6.0);
                                    let notes_h = (ui.available_height() - 78.0).clamp(90.0, 210.0);
                                    Frame::new()
                                        .fill(theme::LOG)
                                        .stroke(Stroke::new(1.0_f32, theme::BORDER))
                                        .inner_margin(Margin::same(10))
                                        .corner_radius(CornerRadius::same(4))
                                        .show(ui, |ui| {
                                            ui.set_width(ui.available_width());
                                            egui::ScrollArea::vertical()
                                                .id_salt("updater_release_notes")
                                                .max_height(notes_h)
                                                .auto_shrink([false, false])
                                                .show(ui, |ui| {
                                                    let body = if sel.body.trim().is_empty() {
                                                        "(No release notes provided.)"
                                                    } else {
                                                        sel.body.trim()
                                                    };
                                                    ui.add(
                                                        egui::Label::new(
                                                            RichText::new(body)
                                                                .color(theme::MUTED)
                                                                .size(12.0),
                                                        )
                                                        .wrap(),
                                                    );
                                                });
                                        });
                                });

                            ui.add_space(10.0);

                            // Action buttons for the selected release
                            let can_in_place =
                                !self.is_git_clone && self.launcher_blocker.is_none();
                            ui.horizontal_wrapped(|ui| {
                                if can_in_place {
                                    let lbl = format!("Install {} (in place)", sel.tag_name);
                                    if ui
                                        .add_enabled(
                                            !self.busy,
                                            theme::accent_button(&lbl)
                                                .min_size(Vec2::new(180.0, 32.0)),
                                        )
                                        .clicked()
                                    {
                                        install_in_place = Some(sel.clone());
                                    }
                                    if ui
                                        .add_enabled(
                                            !self.busy,
                                            theme::secondary_button("Download to folder...")
                                                .min_size(Vec2::new(150.0, 32.0)),
                                        )
                                        .clicked()
                                    {
                                        if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                                            download_to_dir = Some((sel.clone(), dir));
                                        }
                                    }
                                } else {
                                    let lbl = format!(
                                        "Download & Install {} to folder...",
                                        sel.tag_name
                                    );
                                    if ui
                                        .add_enabled(
                                            !self.busy,
                                            theme::accent_button(&lbl)
                                                .min_size(Vec2::new(220.0, 32.0)),
                                        )
                                        .clicked()
                                    {
                                        if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                                            download_to_dir = Some((sel.clone(), dir));
                                        }
                                    }
                                }
                            });
                            if !can_in_place {
                                ui.add_space(4.0);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(
                                            "Running from a git source checkout — downloads extract into a folder you choose without touching .git. Use the Source (rust-test) tab to update this checkout.",
                                        )
                                        .color(theme::FAINT)
                                        .size(11.5),
                                    )
                                    .wrap(),
                                );
                            }
                        }
                    }
                }
                updater::ReleaseChannel::SourceRustTest => {
                    theme::card_frame()
                        .inner_margin(Margin::same(16))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(
                                RichText::new("Source checkout (rust-test)")
                                    .color(theme::TEXT)
                                    .strong()
                                    .size(14.5),
                            );
                            ui.add_space(6.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!(
                                        "Temporarily decoupled from main and v3-testing: source updates track github.com/{} branch '{}' solely.",
                                        updater::UPDATE_REPO,
                                        updater::GIT_BRANCH
                                    ))
                                    .color(theme::MUTED)
                                    .size(12.5),
                                )
                                .wrap(),
                            );
                            ui.add_space(10.0);

                            if self.is_git_clone {
                                Frame::new()
                                    .fill(theme::LOG)
                                    .stroke(Stroke::new(1.0_f32, theme::BORDER))
                                    .inner_margin(Margin::same(12))
                                    .corner_radius(CornerRadius::same(4))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        if let Some(g) = &self.git_state {
                                            ui.label(
                                                RichText::new(format!(
                                                    "Local branch:   {} @ {}",
                                                    g.branch, g.head
                                                ))
                                                .monospace()
                                                .color(theme::TEXT)
                                                .size(12.5),
                                            );
                                            ui.label(
                                                RichText::new(format!(
                                                    "Remote target:  origin/{} @ {} ({} behind, {} ahead)",
                                                    g.target, g.latest, g.behind, g.ahead
                                                ))
                                                .monospace()
                                                .color(if g.behind > 0 {
                                                    theme::WARN
                                                } else {
                                                    theme::OK
                                                })
                                                .size(12.5),
                                            );
                                            ui.label(
                                                RichText::new(format!(
                                                    "Working tree:   {} edited tracked file(s)",
                                                    g.dirty
                                                ))
                                                .monospace()
                                                .color(theme::MUTED)
                                                .size(12.5),
                                            );
                                        } else {
                                            ui.label(
                                                RichText::new(
                                                    "Click Check origin/rust-test to inspect remote commits.",
                                                )
                                                .color(theme::MUTED)
                                                .size(12.0),
                                            );
                                        }
                                    });

                                ui.add_space(12.0);
                                let git_enabled = !self.busy && self.launcher_blocker.is_none();
                                ui.horizontal_wrapped(|ui| {
                                    if ui
                                        .add_enabled(
                                            git_enabled,
                                            theme::secondary_button("Check origin/rust-test")
                                                .min_size(Vec2::new(150.0, 32.0)),
                                        )
                                        .clicked()
                                    {
                                        do_refresh_git = true;
                                    }
                                    if ui
                                        .add_enabled(
                                            git_enabled,
                                            theme::accent_button("Pull rust-test (ff-only)")
                                                .min_size(Vec2::new(165.0, 32.0)),
                                        )
                                        .clicked()
                                    {
                                        do_git_pull = true;
                                    }
                                    if ui
                                        .add_enabled(
                                            git_enabled,
                                            theme::secondary_button("Force sync to origin/rust-test")
                                                .min_size(Vec2::new(180.0, 32.0)),
                                        )
                                        .clicked()
                                    {
                                        do_git_force = true;
                                    }
                                });

                                ui.add_space(8.0);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(
                                            "Force sync stashes uncommitted files and saves local commits to an openlauncher-backup-<time> branch before resetting to origin/rust-test. Rebuild with cargo build --release after pulling Rust changes.",
                                        )
                                        .color(theme::FAINT)
                                        .size(11.5),
                                    )
                                    .wrap(),
                                );
                            } else {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!(
                                            "This install folder ({}) is not a git clone. To work from source on rust-test, clone github.com/{} on branch '{}', or pick a Stable / Pre-Release build above.",
                                            self.root.display(),
                                            updater::UPDATE_REPO,
                                            updater::GIT_BRANCH
                                        ))
                                        .color(theme::MUTED)
                                        .size(12.5),
                                    )
                                    .wrap(),
                                );
                                ui.add_space(8.0);
                                if ui
                                    .add(theme::secondary_button("Open rust-test on GitHub"))
                                    .clicked()
                                {
                                    open_url = Some(format!(
                                        "https://github.com/{}/tree/{}",
                                        updater::UPDATE_REPO,
                                        updater::GIT_BRANCH
                                    ));
                                }
                            }
                        });
                }
            }

            if let Some(st) = &self.updater_status {
                ui.add_space(8.0);
                ui.add(
                    egui::Label::new(RichText::new(st).color(theme::MUTED).size(11.5)).wrap(),
                );
            }
        });

        self.updater_open = open;

        if do_refresh_releases {
            self.fetch_updater_releases(ctx);
        }
        if do_refresh_git {
            self.check_launcher(ctx, false);
        }
        if do_git_pull {
            self.start_git_update(ctx, false, Some(updater::GIT_BRANCH.to_string()));
        }
        if do_git_force {
            self.force_launcher_update();
        }
        if let Some(rel) = install_in_place {
            let ver = rel.tag_name.trim_start_matches('v').to_string();
            let what = format!("OpenLauncher {}", rel.tag_name);
            let title = format!("Install {}", rel.tag_name);
            self.prompt_install_release(&title, &what, "Install now?", Some(ver), "");
        }
        if let Some((rel, dir)) = download_to_dir {
            self.start_download_release_to_dir(ctx, rel, dir);
        }
        if let Some(url) = open_url {
            self.open_url(&url);
        }
    }

    // ------------------------------------------------------------------ Modals

    fn ui_modal(&mut self, ctx: &egui::Context) {
        let Some(modal) = self.modal.clone() else {
            return;
        };

        // Dim background behind modal
        let screen = ctx.screen_rect();
        egui::Area::new(egui::Id::new("modal_backdrop"))
            .fixed_pos(screen.min)
            .order(egui::Order::Middle)
            .show(ctx, |ui| {
                let resp = ui.allocate_rect(screen, Sense::click());
                ui.painter()
                    .rect_filled(screen, 0.0, Color32::from_black_alpha(150));
                let _ = resp;
            });

        let mut close_modal = false;
        let mut confirmed_action: Option<ConfirmAction> = None;

        let (title, title_color) = match &modal {
            Modal::Info { title, .. } => (title.clone(), theme::TEXT),
            Modal::Warning { title, .. } => (title.clone(), theme::WARN),
            Modal::Error { title, .. } => (title.clone(), theme::BAD),
            Modal::Confirm { title, .. } => (title.clone(), theme::TEXT),
        };

        egui::Window::new(RichText::new(&title).color(title_color).strong())
            .id(egui::Id::new("openlauncher_modal"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .default_width(500.0)
            .max_width(560.0)
            .order(egui::Order::Foreground)
            .frame(
                Frame::new()
                    .fill(theme::CARD)
                    .stroke(Stroke::new(1.0_f32, theme::BORDER))
                    .inner_margin(Margin::same(20))
                    .corner_radius(CornerRadius::same(6)),
            )
            .show(ctx, |ui| {
                let body = match &modal {
                    Modal::Info { body, .. }
                    | Modal::Warning { body, .. }
                    | Modal::Error { body, .. }
                    | Modal::Confirm { body, .. } => body,
                };
                ui.add(egui::Label::new(RichText::new(body).color(theme::TEXT).size(13.0)).wrap());
                ui.add_space(16.0);

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| match &modal {
                    Modal::Info { .. } | Modal::Warning { .. } | Modal::Error { .. } => {
                        if ui
                            .add(theme::accent_button("OK").min_size(Vec2::new(88.0, 30.0)))
                            .clicked()
                        {
                            close_modal = true;
                        }
                    }
                    Modal::Confirm {
                        confirm_label,
                        cancel_label,
                        action,
                        ..
                    } => {
                        if ui
                            .add(
                                theme::accent_button(confirm_label)
                                    .min_size(Vec2::new(110.0, 30.0)),
                            )
                            .clicked()
                        {
                            confirmed_action = Some(action.clone());
                            close_modal = true;
                        }
                        ui.add_space(6.0);
                        if ui
                            .add(
                                theme::secondary_button(cancel_label)
                                    .min_size(Vec2::new(88.0, 30.0)),
                            )
                            .clicked()
                        {
                            close_modal = true;
                        }
                    }
                });
            });

        if close_modal {
            self.modal = None;
        }
        if let Some(action) = confirmed_action {
            match action {
                ConfirmAction::StartEsysAnyway => self.launch_esys_now(ctx),
                ConfirmAction::FullBuild => self.start_step(ctx, "build"),
                ConfirmAction::UpdateDefsWithLocalChanges => self.start_update_defs(ctx),
                ConfirmAction::ForceGitUpdate => self.start_git_update(ctx, true, None),
                ConfirmAction::SwitchGitBranch { target } => {
                    self.start_git_update(ctx, true, Some(target));
                }
                ConfirmAction::InstallRelease {
                    title,
                    version,
                    changed,
                } => self.start_install_release(ctx, title, version, changed),
            }
        }
    }
}

impl eframe::App for LauncherApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_messages(ctx);
        self.tick_startup_timers(ctx);

        self.ui_sidebar(ctx);

        let main_frame = Frame::new()
            .fill(theme::BG)
            .inner_margin(Margin {
                left: 28,
                right: 28,
                top: 20,
                bottom: 16,
            });
        egui::CentralPanel::default()
            .frame(main_frame)
            .show(ctx, |ui| {
                self.ui_header_and_progress(ui);
                match self.page {
                    Page::Home => self.ui_home(ui, ctx),
                    Page::Settings => self.ui_settings(ui, ctx),
                    Page::Activity => self.ui_activity(ui, ctx),
                }
            });

        self.ui_updater_window(ctx);
        self.ui_modal(ctx);
    }
}

#[derive(Clone, Copy)]
enum DirField {
    Esys,
    Psdz,
    Workspace,
    BimmerCode,
    CheatSheets,
}

fn settings_row_wrapper(
    ui: &mut egui::Ui,
    label_w: f32,
    field_w: f32,
    label: &str,
    help: &str,
    help_color: Color32,
    widget_fn: impl FnOnce(&mut egui::Ui, f32),
) {
    ui.horizontal(|ui| {
        ui.add_sized(
            [label_w, 26.0],
            egui::Label::new(RichText::new(label).color(theme::TEXT).strong()).wrap(),
        );
        widget_fn(ui, field_w);
    });
    ui.horizontal(|ui| {
        ui.add_space(label_w + 8.0);
        ui.allocate_ui_with_layout(
            Vec2::new(field_w, 0.0),
            Layout::top_down(Align::Min),
            |ui| {
                ui.set_max_width(field_w);
                ui.add(
                    egui::Label::new(RichText::new(help).color(help_color).size(11.5)).wrap(),
                );
            },
        );
    });
    ui.add_space(6.0);
}

fn send_bg(tx: &Sender<BgMsg>, ctx: &egui::Context, msg: BgMsg) {
    let _ = tx.send(msg);
    ctx.request_repaint();
}

fn load_small_icon(ctx: &egui::Context, path: &Path, name: &str) -> Option<TextureHandle> {
    let img = image::open(path).ok()?;
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let ci = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
    Some(ctx.load_texture(name, ci, TextureOptions::LINEAR))
}

fn list_contexts(data_dir: &Path) -> Vec<String> {
    let mut out = vec!["none".to_string()];
    let ctx_dir = data_dir.join("contexts");
    if let Ok(rd) = fs::read_dir(ctx_dir) {
        let mut names: Vec<String> = rd
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                if p.is_file()
                    && p.extension()
                        .and_then(|s| s.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("xml"))
                {
                    e.file_name().into_string().ok()
                } else {
                    None
                }
            })
            .collect();
        names.sort();
        out.extend(names);
    }
    out
}

fn build_chassis_list(targets: &TargetTables) -> Vec<String> {
    let mut set = BTreeSet::new();
    for k in targets.chassis_target.keys() {
        set.insert(k.clone());
    }
    for k in targets.chassis_series.keys() {
        set.insert(k.clone());
    }
    set.into_iter().collect()
}

fn count_matching_files(dir: &Path, prefix: &str, suffix: &str) -> usize {
    let Ok(rd) = fs::read_dir(dir) else {
        return 0;
    };
    rd.flatten()
        .filter(|e| {
            e.path().is_file()
                && e.file_name()
                    .to_str()
                    .is_some_and(|n| n.starts_with(prefix) && n.ends_with(suffix))
        })
        .count()
}

fn count_backup_files(dir: &Path) -> usize {
    let Ok(rd) = fs::read_dir(dir) else {
        return 0;
    };
    rd.flatten()
        .filter(|e| {
            e.path().is_file()
                && e.path()
                    .extension()
                    .and_then(|s| s.to_str())
                    .is_some_and(|ext| {
                        ext.eq_ignore_ascii_case("cod") || ext.eq_ignore_ascii_case("dat")
                    })
        })
        .count()
}

fn format_thousands(n: usize) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_thousands_groups_digits() {
        assert_eq!(format_thousands(0), "0");
        assert_eq!(format_thousands(999), "999");
        assert_eq!(format_thousands(1_000), "1,000");
        assert_eq!(format_thousands(12_345), "12,345");
        assert_eq!(format_thousands(1_234_567), "1,234,567");
    }

    #[test]
    fn settings_form_roundtrips_defaults() {
        let cfg = Config::default();
        let tables = TargetTables::default();
        let form = SettingsForm::from_cfg(&cfg, &tables);
        assert_eq!(form.ui_language, "en");
        assert_eq!(form.series, "G020");
        assert_eq!(form.context, "G20_LCI_US_330ixDrive_89FF.xml");
        assert!(!form.export_all_versions);
        assert!(!form.try_untested_esys);
        assert!(!form.experimental_java17);
    }

    #[test]
    fn list_contexts_always_includes_none() {
        let missing = Path::new("nonexistent_dir_for_openlauncher_test");
        assert_eq!(list_contexts(missing), vec!["none".to_string()]);
    }
}
