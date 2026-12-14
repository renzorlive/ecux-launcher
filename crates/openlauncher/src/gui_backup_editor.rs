//! Native egui BimmerCode Backup Editor window.
//!
//! Full parity with `ocm/bc_gui.py`: browse iOS (`.cod`) and Android (`.dat`) backups,
//! inspect and filter parameters (virtualized for 5,000+ rows at 60 FPS), stage edits
//! with validation, diff two backups, verify originals, and write verified new backups
//! to `out/` without ever modifying `originals/`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use std::thread;

use anyhow::{anyhow, Result};
use egui::{
    Align, Color32, CornerRadius, Frame, Key, Layout, Margin, RichText, ScrollArea, Sense, Stroke,
    TextEdit, Vec2,
};
use egui_extras::{Column, TableBuilder};
use ocm_core::bimmercode::{
    self, Backup, BackupSummary, BcPaths, DiffEntry, FuncRow, ValRow,
};
use ocm_core::config::{self, Paths};
use ocm_core::defdb::pipeline;

use crate::i18n::Translator;
use crate::theme;

const STAGED_ROW_BG: Color32 = Color32::from_rgb(0x36, 0x26, 0x16);
const SELECTED_VAL_BG: Color32 = Color32::from_rgb(0x28, 0x28, 0x32);
const SYSTEM_BADGE_BG: Color32 = Color32::from_rgb(0x47, 0x1c, 0x21);

/// Launch the BimmerCode Backup Editor native window.
pub fn run_backup_editor() -> Result<()> {
    let root = config::default_root();
    let paths = Paths::load(&root)?;
    let tr = Translator::new(&paths.cfg.ui_language);
    let title = tr.tr("BimmerCode Backup Editor - Open CAFD Map").into_owned();

    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1500.0, 850.0])
        .with_min_inner_size([1000.0, 560.0]);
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
                opts.fallback_theme = egui::Theme::Dark;
            });
            cc.egui_ctx.set_theme(egui::Theme::Dark);
            theme::configure_egui(&cc.egui_ctx);
            Ok(Box::new(BackupEditorApp::new(cc, paths)))
        }),
    )
    .map_err(|e| anyhow!("failed to run BimmerCode Backup Editor: {e}"))
}

// ------------------------------------------------------------------ state types

enum BgEvent {
    Status(String),
    DefsDone(Result<BTreeSet<(String, String)>, String>),
    ImportDone {
        copied: Result<usize, String>,
        defs: Option<Result<BTreeSet<(String, String)>, String>>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FeedbackKind {
    Info,
    Ok,
    Error,
}

#[derive(Debug, Clone)]
struct ParamEntry {
    func: FuncRow,
    cur_hex: Option<String>,
    cur_label: String,
    is_protected: bool,
    is_placeholder: bool,
    group_display: String,
    byte_mask_display: String,
    search_haystack: String,
}

#[derive(Debug, Clone)]
struct StagedEntry {
    hex: String,
    label: String,
}

enum ActiveModal {
    Info {
        title: String,
        body: String,
    },
    Error {
        title: String,
        body: String,
    },
    ConfirmDiscard {
        pending_path: PathBuf,
    },
    ConfirmWrite,
    Diff {
        header_a: String,
        header_b: String,
        entries: Vec<DiffEntry>,
    },
}

struct BackupEditorApp {
    paths: Paths,
    bc_paths: BcPaths,
    tr: Translator,

    // Background worker state
    busy: bool,
    bg_rx: Option<mpsc::Receiver<BgEvent>>,
    status_text: String,

    // Left pane: backups
    backups: Vec<BackupSummary>,
    selected_backups: Vec<PathBuf>,

    // Loaded backup & parameter table
    loaded_backup: Option<Backup>,
    loaded_ecu: String,
    loaded_missing_cafds: Vec<String>,
    params: Vec<ParamEntry>,
    pk_to_index: HashMap<i64, usize>,
    groups: Vec<String>,

    // Filters
    search_query: String,
    selected_group: String, // empty = All groups
    named_only: bool,
    staged_only: bool,
    filtered_indices: Vec<usize>,
    filter_dirty: bool,
    scroll_to_filtered_row: Option<usize>,

    // Right pane: selected parameter & staging
    selected_pk: Option<i64>,
    selected_values: Vec<ValRow>,
    custom_hex_input: String,
    allow_custom_outside_list: bool,
    stage_feedback: Option<(FeedbackKind, String)>,

    // Staged changes & write note
    staged: BTreeMap<i64, StagedEntry>,
    note: String,

    // Active modal dialog
    modal: Option<ActiveModal>,
}

impl BackupEditorApp {
    fn new(cc: &eframe::CreationContext<'_>, paths: Paths) -> Self {
        let tr = Translator::new(&paths.cfg.ui_language);
        let bc_paths = pipeline::bc_paths_from(&paths);

        let workspace_err = bimmercode::ensure_workspace(&bc_paths)
            .err()
            .map(|e| e.to_string());

        let status_text = tr
            .tr("Preparing definitions for your backups ...")
            .into_owned();

        let mut app = Self {
            paths,
            bc_paths,
            tr,
            busy: false,
            bg_rx: None,
            status_text,
            backups: Vec::new(),
            selected_backups: Vec::new(),
            loaded_backup: None,
            loaded_ecu: String::new(),
            loaded_missing_cafds: Vec::new(),
            params: Vec::new(),
            pk_to_index: HashMap::new(),
            groups: Vec::new(),
            search_query: String::new(),
            selected_group: String::new(),
            named_only: false,
            staged_only: false,
            filtered_indices: Vec::new(),
            filter_dirty: false,
            scroll_to_filtered_row: None,
            selected_pk: None,
            selected_values: Vec::new(),
            custom_hex_input: String::new(),
            allow_custom_outside_list: false,
            stage_feedback: None,
            staged: BTreeMap::new(),
            note: String::new(),
            modal: workspace_err.map(|body| ActiveModal::Error {
                title: "Workspace".to_string(),
                body,
            }),
        };

        app.refresh_backup_list();
        app.start_prepare(&cc.egui_ctx);
        app
    }

    fn reload_config_paths(&mut self) {
        if let Ok(fresh) = Paths::load(&self.paths.root) {
            self.bc_paths = pipeline::bc_paths_from(&fresh);
            self.paths = fresh;
            let _ = bimmercode::ensure_workspace(&self.bc_paths);
        }
    }

    // ------------------------------------------------------------------ background jobs

    fn start_prepare(&mut self, ctx: &egui::Context) {
        if self.busy {
            return;
        }
        self.reload_config_paths();
        self.busy = true;
        self.status_text = self
            .tr
            .tr("Preparing definitions for your backups ...")
            .into_owned();

        let (tx, rx) = mpsc::channel();
        self.bg_rx = Some(rx);

        let paths = self.paths.clone();
        let ctx_clone = ctx.clone();

        thread::spawn(move || {
            let res = pipeline::ensure_backup_defs(&paths, &mut |line| {
                let _ = tx.send(BgEvent::Status(line.to_string()));
                ctx_clone.request_repaint();
            })
            .map_err(|e| format!("{e:#}"));
            let _ = tx.send(BgEvent::DefsDone(res));
            ctx_clone.request_repaint();
        });
    }

    fn start_import(&mut self, ctx: &egui::Context) {
        if self.busy {
            return;
        }
        self.reload_config_paths();
        self.busy = true;
        self.status_text = "Importing new backups ...".to_string();

        let (tx, rx) = mpsc::channel();
        self.bg_rx = Some(rx);

        let paths = self.paths.clone();
        let bc_paths = self.bc_paths.clone();
        let ctx_clone = ctx.clone();

        thread::spawn(move || {
            let copied = bimmercode::import_from_source(&bc_paths, None)
                .map_err(|e| format!("{e:#}"));
            let defs = if copied.is_ok() {
                let _ = tx.send(BgEvent::Status(
                    "Preparing definitions for your backups ...".to_string(),
                ));
                ctx_clone.request_repaint();
                Some(
                    pipeline::ensure_backup_defs(&paths, &mut |line| {
                        let _ = tx.send(BgEvent::Status(line.to_string()));
                        ctx_clone.request_repaint();
                    })
                    .map_err(|e| format!("{e:#}")),
                )
            } else {
                None
            };
            let _ = tx.send(BgEvent::ImportDone { copied, defs });
            ctx_clone.request_repaint();
        });
    }

    fn poll_background(&mut self) {
        let mut finished = false;
        let mut events = Vec::new();
        if let Some(rx) = &self.bg_rx {
            loop {
                match rx.try_recv() {
                    Ok(ev) => events.push(ev),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        finished = true;
                        break;
                    }
                }
            }
        }

        for ev in events {
            match ev {
                BgEvent::Status(msg) => {
                    self.status_text = msg;
                }
                BgEvent::DefsDone(res) => {
                    finished = true;
                    self.busy = false;
                    self.refresh_backup_list();
                    match res {
                        Ok(absent) => {
                            if self.loaded_backup.is_some() {
                                self.update_loaded_status();
                            } else {
                                let count_msg = self
                                    .tr
                                    .tr(&format!("{} backups", self.backups.len()))
                                    .into_owned();
                                if absent.is_empty() {
                                    self.status_text = count_msg;
                                } else {
                                    self.status_text = format!(
                                        "{count_msg} ({} CAFD version(s) not in psdzdata)",
                                        absent.len()
                                    );
                                }
                            }
                        }
                        Err(err) => {
                            self.status_text = self
                                .tr
                                .tr(&format!("{} backups", self.backups.len()))
                                .into_owned();
                            self.modal = Some(ActiveModal::Error {
                                title: self.tr.tr("Definitions").into_owned(),
                                body: err,
                            });
                        }
                    }
                }
                BgEvent::ImportDone { copied, defs } => {
                    finished = true;
                    self.busy = false;
                    self.refresh_backup_list();

                    match copied {
                        Err(err) => {
                            self.status_text = self
                                .tr
                                .tr(&format!("{} backups", self.backups.len()))
                                .into_owned();
                            self.modal = Some(ActiveModal::Error {
                                title: "Import".to_string(),
                                body: err,
                            });
                        }
                        Ok(n) => {
                            let mut body = if n == 0 {
                                format!(
                                    "No new backups found in source folder.\n({} backups total in workspace)",
                                    self.backups.len()
                                )
                            } else {
                                format!(
                                    "Imported {n} new backup(s) into originals\\.\n({} backups total in workspace)",
                                    self.backups.len()
                                )
                            };
                            let mut is_err = false;
                            if let Some(dres) = defs {
                                match dres {
                                    Ok(absent) => {
                                        if !absent.is_empty() {
                                            let list: Vec<String> = absent
                                                .iter()
                                                .map(|(c, v)| format!("{c}_{v}"))
                                                .collect();
                                            body.push_str(&format!(
                                                "\n\nNote: CAFD version(s) not in psdzdata:\n{}",
                                                list.join(", ")
                                            ));
                                        }
                                    }
                                    Err(derr) => {
                                        is_err = true;
                                        body.push_str(&format!(
                                            "\n\nDefinitions error:\n{derr}"
                                        ));
                                    }
                                }
                            }
                            if self.loaded_backup.is_some() {
                                self.update_loaded_status();
                            } else {
                                self.status_text = self
                                    .tr
                                    .tr(&format!("{} backups", self.backups.len()))
                                    .into_owned();
                            }
                            self.modal = Some(if is_err {
                                ActiveModal::Error {
                                    title: "Import".to_string(),
                                    body,
                                }
                            } else {
                                ActiveModal::Info {
                                    title: "Import".to_string(),
                                    body,
                                }
                            });
                        }
                    }
                }
            }
        }

        if finished {
            self.bg_rx = None;
            self.busy = false;
        }
    }

    // ------------------------------------------------------------------ backups & loading

    fn refresh_backup_list(&mut self) {
        let con = if self.bc_paths.db.exists() {
            bimmercode::open_db_ro(&self.bc_paths.db).ok()
        } else {
            None
        };
        self.backups = bimmercode::list_backups(con.as_ref(), &self.bc_paths);
        // Drop any selected backup paths that no longer exist
        let existing: BTreeSet<&Path> = self.backups.iter().map(|b| b.path.as_path()).collect();
        self.selected_backups
            .retain(|p| existing.contains(p.as_path()));
    }

    fn request_load_backup(&mut self, path: PathBuf) {
        if self.busy {
            self.modal = Some(ActiveModal::Info {
                title: self.tr.tr("Definitions").into_owned(),
                body: self
                    .tr
                    .tr("The definitions for your backups aren't ready yet.")
                    .into_owned(),
            });
            return;
        }
        if self.loaded_backup.as_ref().map(|b| b.path()) == Some(path.as_path()) {
            return;
        }
        if !self.staged.is_empty() {
            self.modal = Some(ActiveModal::ConfirmDiscard { pending_path: path });
            return;
        }
        self.selected_backups = vec![path.clone()];
        self.load_backup(&path);
    }

    fn load_backup(&mut self, path: &Path) {
        if !self.bc_paths.db.exists() {
            self.modal = Some(ActiveModal::Error {
                title: self.tr.tr("Definitions").into_owned(),
                body: self
                    .tr
                    .tr("The definitions for your backups aren't ready yet.")
                    .into_owned(),
            });
            return;
        }

        let con = match bimmercode::open_db_ro(&self.bc_paths.db) {
            Ok(c) => c,
            Err(e) => {
                self.modal = Some(ActiveModal::Error {
                    title: self.tr.tr("Definitions").into_owned(),
                    body: format!("{e:#}"),
                });
                return;
            }
        };

        let backup = match bimmercode::open_backup(path) {
            Ok(b) => b,
            Err(e) => {
                self.modal = Some(ActiveModal::Error {
                    title: "Open backup".to_string(),
                    body: format!("{e:#}"),
                });
                return;
            }
        };

        let (funcs, missing) = match bimmercode::functions_with_missing(&con, &backup) {
            Ok(res) => res,
            Err(e) => {
                self.loaded_backup = None;
                self.params.clear();
                self.pk_to_index.clear();
                self.filtered_indices.clear();
                self.groups.clear();
                self.selected_pk = None;
                self.selected_values.clear();
                self.staged.clear();
                self.modal = Some(ActiveModal::Error {
                    title: self.tr.tr("Not in definition DB").into_owned(),
                    body: format!("{e:#}"),
                });
                return;
            }
        };

        let blocks = backup.blocks();
        let ecu = bimmercode::ecu_name(Some(&con), &backup);

        let mut params = Vec::with_capacity(funcs.len());
        let mut pk_to_index = HashMap::with_capacity(funcs.len());
        let mut group_set = BTreeSet::new();

        for (i, f) in funcs.into_iter().enumerate() {
            let cur_hex = blocks
                .get(&f.addr)
                .and_then(|buf| bimmercode::extract(buf, f.start, f.end, &f.mask));
            let cur_label = match &cur_hex {
                Some(h) => bimmercode::label_for(&con, f.pk, h)
                    .unwrap_or_else(|_| "(custom value)".to_string()),
                None => "?".to_string(),
            };
            let is_protected = bimmercode::is_protected_func(&f);
            let group_display = if f.group.is_empty() {
                f.addr.clone()
            } else {
                format!("{} {}", f.addr, f.group)
            };
            group_set.insert(group_display.clone());

            let is_placeholder = is_placeholder_name(&f.name, &f.group, &f.addr);

            let byte_mask_display = if f.start == f.end {
                format!("{} / {}", f.start, f.mask)
            } else {
                format!("{}-{} / {}", f.start, f.end, f.mask)
            };

            let search_haystack = format!(
                "{} {} {} {} {} {} {}",
                f.addr,
                f.group,
                f.name,
                cur_label,
                f.comment,
                f.hint,
                cur_hex.as_deref().unwrap_or("")
            )
            .to_ascii_lowercase();

            pk_to_index.insert(f.pk, i);
            params.push(ParamEntry {
                func: f,
                cur_hex,
                cur_label,
                is_protected,
                is_placeholder,
                group_display,
                byte_mask_display,
                search_haystack,
            });
        }

        self.loaded_ecu = ecu;
        self.loaded_missing_cafds = missing;
        self.loaded_backup = Some(backup);
        self.params = params;
        self.pk_to_index = pk_to_index;
        self.groups = group_set.into_iter().collect();
        self.selected_group.clear();
        self.staged.clear();
        self.selected_pk = None;
        self.selected_values.clear();
        self.custom_hex_input.clear();
        self.stage_feedback = None;
        self.filter_dirty = true;
        self.rebuild_filtered_indices();
        self.update_loaded_status();
    }

    fn update_loaded_status(&mut self) {
        if let Some(backup) = &self.loaded_backup {
            let fname = backup
                .path()
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("?");
            let mut s = format!(
                "{} CAFD_{}_{}  {}  {}  ({} parameters)",
                self.loaded_ecu,
                backup.cafd(),
                backup.ver(),
                backup.when(),
                fname,
                self.params.len()
            );
            if !self.loaded_missing_cafds.is_empty() {
                s.push_str(&format!(
                    "  [missing: {}]",
                    self.loaded_missing_cafds.join(", ")
                ));
            }
            self.status_text = s;
        }
    }

    // ------------------------------------------------------------------ filtering & selection

    fn rebuild_filtered_indices(&mut self) {
        self.filtered_indices.clear();
        let q = self.search_query.trim().to_ascii_lowercase();
        let gaddr = if self.selected_group.is_empty() {
            None
        } else {
            self.selected_group.split_whitespace().next()
        };

        for (idx, entry) in self.params.iter().enumerate() {
            if let Some(addr) = gaddr {
                if entry.func.addr != addr {
                    continue;
                }
            }
            if self.named_only && entry.is_placeholder {
                continue;
            }
            if self.staged_only && !self.staged.contains_key(&entry.func.pk) {
                continue;
            }
            if !q.is_empty() && !entry.search_haystack.contains(&q) {
                // Also match against staged hex/label if staged
                let staged_hit = self.staged.get(&entry.func.pk).is_some_and(|st| {
                    st.hex.to_ascii_lowercase().contains(&q)
                        || st.label.to_ascii_lowercase().contains(&q)
                });
                if !staged_hit {
                    continue;
                }
            }
            self.filtered_indices.push(idx);
        }
        self.filter_dirty = false;
    }

    fn select_param(&mut self, pk: i64) {
        if self.selected_pk == Some(pk) {
            return;
        }
        self.selected_pk = Some(pk);
        self.selected_values.clear();
        self.stage_feedback = None;

        if let Some(&idx) = self.pk_to_index.get(&pk) {
            let entry = &self.params[idx];
            if let Some(st) = self.staged.get(&pk) {
                self.custom_hex_input = st.hex.clone();
            } else if let Some(cur) = &entry.cur_hex {
                self.custom_hex_input = cur.clone();
            } else {
                self.custom_hex_input.clear();
            }
        }

        if let Ok(con) = bimmercode::open_db_ro(&self.bc_paths.db) {
            if let Ok(vals) = bimmercode::values(&con, pk) {
                self.selected_values = vals;
            }
        }
    }

    fn jump_to_param(&mut self, pk: i64) {
        self.select_param(pk);
        if let Some(&param_idx) = self.pk_to_index.get(&pk) {
            let pos = self.filtered_indices.iter().position(|&i| i == param_idx);
            if let Some(row) = pos {
                self.scroll_to_filtered_row = Some(row);
            } else {
                // Parameter hidden by active filters — reset filters so user can see it
                self.search_query.clear();
                self.selected_group.clear();
                self.named_only = false;
                self.rebuild_filtered_indices();
                if let Some(row) = self.filtered_indices.iter().position(|&i| i == param_idx) {
                    self.scroll_to_filtered_row = Some(row);
                }
            }
        }
    }

    // ------------------------------------------------------------------ staging

    fn say(&mut self, kind: FeedbackKind, msg: impl Into<String>) {
        self.stage_feedback = Some((kind, msg.into()));
    }

    fn stage_hex(&mut self, pk: i64, raw_hx: &str, known_label: Option<String>) {
        let Some(&idx) = self.pk_to_index.get(&pk) else {
            return;
        };
        let entry = self.params[idx].clone();
        if entry.is_protected {
            let msg = self
                .tr
                .tr("SYSTEM (signature) datagroups can't be edited.")
                .into_owned();
            self.say(FeedbackKind::Error, format!("Not staged: {msg}"));
            return;
        }

        let Some(backup) = &self.loaded_backup else {
            return;
        };
        let blocks = backup.blocks();
        let Some(orig_block) = blocks.get(&entry.func.addr) else {
            self.say(
                FeedbackKind::Error,
                format!("Not staged: block {} missing from backup.", entry.func.addr),
            );
            return;
        };

        // Dry-run insert on a scratch buffer to validate byte width & bitmask
        let mut scratch = orig_block.clone();
        if let Err(e) = bimmercode::insert(
            &mut scratch,
            entry.func.start,
            entry.func.end,
            &entry.func.mask,
            raw_hx,
        ) {
            self.say(FeedbackKind::Error, format!("Not staged: {e}"));
            return;
        }

        let hx = match bimmercode::extract(
            &scratch,
            entry.func.start,
            entry.func.end,
            &entry.func.mask,
        ) {
            Some(normalized) => normalized,
            None => raw_hx.trim().to_ascii_uppercase(),
        };

        let cur = entry.cur_hex.as_deref();
        if cur == Some(hx.as_str()) {
            let was = self.staged.remove(&pk).is_some();
            if self.staged_only {
                self.filter_dirty = true;
            }
            self.say(
                FeedbackKind::Info,
                format!(
                    "{}: that is the backup's current value - nothing to stage{}",
                    entry.func.name,
                    if was {
                        " (the earlier staged change was removed)."
                    } else {
                        "."
                    }
                ),
            );
            return;
        }

        let label = known_label.unwrap_or_else(|| {
            if let Some(v) = self.selected_values.iter().find(|v| v.hex == hx) {
                v.label.clone()
            } else if let Ok(con) = bimmercode::open_db_ro(&self.bc_paths.db) {
                bimmercode::label_for(&con, pk, &hx)
                    .unwrap_or_else(|_| "(custom value)".to_string())
            } else {
                "(custom value)".to_string()
            }
        });

        let nbytes = hx.len() / 2;
        let diff_suffix = if nbytes > 1 {
            if let Some(cur_h) = cur {
                let diff = hx
                    .as_bytes()
                    .chunks(2)
                    .zip(cur_h.as_bytes().chunks(2))
                    .filter(|(a, b)| a != b)
                    .count();
                format!("  ({diff} of {nbytes} bytes differ)")
            } else {
                String::new()
            }
        } else {
            String::new()
        };

        self.staged.insert(pk, StagedEntry { hex: hx.clone(), label });
        self.custom_hex_input = hx.clone();
        if self.staged_only {
            self.filter_dirty = true;
        }
        self.say(
            FeedbackKind::Ok,
            format!(
                "Staged {} = {}{diff_suffix}",
                entry.func.name,
                short_hex(&hx, 32)
            ),
        );
    }

    fn stage_custom_input(&mut self) {
        let Some(pk) = self.selected_pk else {
            self.say(
                FeedbackKind::Error,
                self.tr.tr("Select a parameter first.").into_owned(),
            );
            return;
        };
        let Some(&idx) = self.pk_to_index.get(&pk) else {
            return;
        };
        let entry = self.params[idx].clone();
        if entry.is_protected {
            self.say(
                FeedbackKind::Error,
                self.tr
                    .tr("SYSTEM (signature) datagroups can't be edited.")
                    .into_owned(),
            );
            return;
        }

        let raw = self.custom_hex_input.trim().to_string();
        if raw.is_empty() {
            self.say(
                FeedbackKind::Error,
                self.tr
                    .tr("Type or paste a value into the custom value box first.")
                    .into_owned(),
            );
            return;
        }

        // Validate hex/label via bimmercode::resolve_value (which internally uses pasted_hex)
        // and fallback to pasted_hex if DB cannot be opened.
        let resolved: Result<(String, bool)> = match bimmercode::open_db_ro(&self.bc_paths.db) {
            Ok(con) => bimmercode::resolve_value(&con, &entry.func, &raw),
            Err(e) => match bimmercode::pasted_hex(&raw) {
                Some(h) => Ok((h.to_ascii_uppercase(), false)),
                None => Err(e),
            },
        };

        match resolved {
            Err(e) => {
                self.say(FeedbackKind::Error, format!("Not staged: {e}"));
            }
            Ok((hx, known)) => {
                if !known && !self.allow_custom_outside_list && !self.selected_values.is_empty() {
                    self.say(
                        FeedbackKind::Error,
                        format!(
                            "Not staged: {} is not one of {}'s values. Tick 'allow values outside the CAFD's list' to stage it anyway.",
                            short_hex(&hx, 32),
                            entry.func.name
                        ),
                    );
                    return;
                }
                self.stage_hex(pk, &hx, None);
            }
        }
    }

    fn unstage_pk(&mut self, pk: i64) {
        if self.staged.remove(&pk).is_some() {
            if self.staged_only {
                self.filter_dirty = true;
            }
            if self.selected_pk == Some(pk) {
                if let Some(&idx) = self.pk_to_index.get(&pk) {
                    self.custom_hex_input =
                        self.params[idx].cur_hex.clone().unwrap_or_default();
                    let name = self.params[idx].func.name.clone();
                    self.say(FeedbackKind::Info, format!("Reset staged change for {name}."));
                }
            }
        }
    }

    fn clear_staged(&mut self) {
        if !self.staged.is_empty() {
            self.staged.clear();
            if self.staged_only {
                self.filter_dirty = true;
            }
            if let Some(pk) = self.selected_pk {
                if let Some(&idx) = self.pk_to_index.get(&pk) {
                    self.custom_hex_input =
                        self.params[idx].cur_hex.clone().unwrap_or_default();
                }
            }
            self.say(FeedbackKind::Info, "Cleared all staged changes.");
        }
    }

    // ------------------------------------------------------------------ toolbar & write actions

    fn run_diff_selected(&mut self) {
        if self.selected_backups.len() != 2 {
            self.modal = Some(ActiveModal::Info {
                title: self.tr.tr("Diff").into_owned(),
                body: self
                    .tr
                    .tr("Ctrl-click exactly two backups (same ECU / CAFD version).")
                    .into_owned(),
            });
            return;
        }
        let con = match bimmercode::open_db_ro(&self.bc_paths.db) {
            Ok(c) => c,
            Err(e) => {
                self.modal = Some(ActiveModal::Error {
                    title: self.tr.tr("Definitions").into_owned(),
                    body: format!("{e:#}"),
                });
                return;
            }
        };
        let a = match bimmercode::open_backup(&self.selected_backups[0]) {
            Ok(b) => b,
            Err(e) => {
                self.modal = Some(ActiveModal::Error {
                    title: self.tr.tr("Diff").into_owned(),
                    body: format!("{e:#}"),
                });
                return;
            }
        };
        let b = match bimmercode::open_backup(&self.selected_backups[1]) {
            Ok(b) => b,
            Err(e) => {
                self.modal = Some(ActiveModal::Error {
                    title: self.tr.tr("Diff").into_owned(),
                    body: format!("{e:#}"),
                });
                return;
            }
        };

        match bimmercode::diff_backups(&con, &a, &b) {
            Ok(entries) => {
                let name_a = a
                    .path()
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("?");
                let name_b = b
                    .path()
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("?");
                self.modal = Some(ActiveModal::Diff {
                    header_a: format!("{name_a} ({})", a.when()),
                    header_b: format!("{name_b} ({})", b.when()),
                    entries,
                });
            }
            Err(e) => {
                self.modal = Some(ActiveModal::Error {
                    title: self.tr.tr("Diff").into_owned(),
                    body: format!("{e:#}"),
                });
            }
        }
    }

    fn run_check_originals(&mut self) {
        self.reload_config_paths();
        let orig_count = bimmercode::backup_files(&self.bc_paths.orig, false).len();
        match bimmercode::check_originals(&self.bc_paths, None) {
            Ok(modified) if modified.is_empty() => {
                self.modal = Some(ActiveModal::Info {
                    title: self.tr.tr("Check originals").into_owned(),
                    body: format!(
                        "All {orig_count} backup(s) in originals\\ match the source folder (SHA-256 verified)."
                    ),
                });
            }
            Ok(modified) => {
                self.modal = Some(ActiveModal::Error {
                    title: self.tr.tr("Check originals").into_owned(),
                    body: format!(
                        "{} file(s) in originals\\ differ from the source folder:\n\n{}",
                        modified.len(),
                        modified.join("\n")
                    ),
                });
            }
            Err(e) => {
                self.modal = Some(ActiveModal::Error {
                    title: self.tr.tr("Check originals").into_owned(),
                    body: format!("{e:#}"),
                });
            }
        }
    }

    fn open_out_folder(&mut self) {
        let _ = std::fs::create_dir_all(&self.bc_paths.out);
        if let Err(e) = open::that(&self.bc_paths.out) {
            self.modal = Some(ActiveModal::Error {
                title: self.tr.tr("Open out folder").into_owned(),
                body: format!("Could not open {}: {e}", self.bc_paths.out.display()),
            });
        }
    }

    fn execute_write_new(&mut self) {
        let Some(backup) = self.loaded_backup.clone() else {
            return;
        };
        if self.staged.is_empty() {
            return;
        }
        let con = match bimmercode::open_db_ro(&self.bc_paths.db) {
            Ok(c) => c,
            Err(e) => {
                self.modal = Some(ActiveModal::Error {
                    title: self.tr.tr("Write failed").into_owned(),
                    body: format!("{e:#}"),
                });
                return;
            }
        };

        let mut changes = Vec::with_capacity(self.staged.len());
        for (&pk, st) in &self.staged {
            if let Some(&idx) = self.pk_to_index.get(&pk) {
                changes.push((self.params[idx].func.clone(), st.hex.clone()));
            }
        }

        match bimmercode::write_new(&self.bc_paths, &con, &backup, &changes, &self.note) {
            Ok(res) => {
                drop(con);
                let log_contents = std::fs::read_to_string(&res.log_path).unwrap_or_default();
                let mut summary = format!(
                    "Backup written and verified:\n{}\n\nChange log:\n{}",
                    res.path.display(),
                    res.log_path.display()
                );
                if !log_contents.trim().is_empty() {
                    summary.push_str("\n\n--- Change log contents ---\n");
                    summary.push_str(log_contents.trim());
                }

                self.staged.clear();
                self.note.clear();
                self.refresh_backup_list();
                self.selected_backups = vec![res.path.clone()];
                self.load_backup(&res.path);

                self.modal = Some(ActiveModal::Info {
                    title: self.tr.tr("New backup written").into_owned(),
                    body: summary,
                });
            }
            Err(e) => {
                self.modal = Some(ActiveModal::Error {
                    title: self.tr.tr("Write failed").into_owned(),
                    body: format!("{e:#}"),
                });
            }
        }
    }

    // ------------------------------------------------------------------ UI rendering

    fn ui_toolbar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("toolbar")
            .frame(
                Frame::new()
                    .fill(theme::SIDE)
                    .stroke(Stroke::new(1.0_f32, theme::BORDER))
                    .inner_margin(Margin::symmetric(10, 7)),
            )
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;

                    let busy = self.busy;
                    if ui
                        .add_enabled(!busy, theme::secondary_button(&self.tr.tr("Refresh")))
                        .clicked()
                    {
                        self.start_prepare(ctx);
                    }

                    let diff_label = if self.selected_backups.len() == 2 {
                        format!("{} (2)", self.tr.tr("Diff 2 selected backups"))
                    } else {
                        self.tr.tr("Diff 2 selected backups").into_owned()
                    };
                    if ui
                        .add_enabled(!busy, theme::secondary_button(&diff_label))
                        .clicked()
                    {
                        self.run_diff_selected();
                    }

                    if ui
                        .add_enabled(
                            !busy,
                            theme::secondary_button(&self.tr.tr("Check originals")),
                        )
                        .clicked()
                    {
                        self.run_check_originals();
                    }

                    if ui
                        .add_enabled(
                            !busy,
                            theme::secondary_button(&self.tr.tr("Open out folder")),
                        )
                        .clicked()
                    {
                        self.open_out_folder();
                    }

                    if ui
                        .add_enabled(
                            !busy,
                            theme::secondary_button(
                                &self.tr.tr("Import new backups from source folder"),
                            ),
                        )
                        .clicked()
                    {
                        self.start_import(ctx);
                    }

                    ui.separator();

                    if busy {
                        ui.spinner();
                    }
                    ui.label(
                        RichText::new(&self.status_text)
                            .color(if busy { theme::WARN } else { theme::MUTED })
                            .size(12.5),
                    );
                });
            });
    }

    fn ui_backups_panel(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("backups")
            .default_width(470.0)
            .min_width(300.0)
            .resizable(true)
            .frame(
                Frame::new()
                    .fill(theme::SIDE)
                    .stroke(Stroke::new(1.0_f32, theme::BORDER))
                    .inner_margin(Margin::same(8)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(self.tr.tr("Backups (ctrl-click two for Diff)").as_ref())
                            .strong()
                            .color(theme::TEXT),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if self.selected_backups.len() == 2 {
                            ui.label(
                                RichText::new("2 selected")
                                    .color(theme::OK)
                                    .size(12.0),
                            );
                        } else {
                            ui.label(
                                RichText::new(format!("{}", self.backups.len()))
                                    .color(theme::MUTED)
                                    .size(12.0),
                            );
                        }
                    });
                });
                ui.add_space(4.0);

                let ctrl_held = ui.input(|i| i.modifiers.ctrl || i.modifiers.command);
                let mut clicked_path: Option<PathBuf> = None;

                let backups_snapshot = &self.backups;
                let selected_set: BTreeSet<&Path> =
                    self.selected_backups.iter().map(|p| p.as_path()).collect();
                let loaded_path = self.loaded_backup.as_ref().map(|b| b.path());

                let h_src = self.tr.tr("src").into_owned();
                let h_diag = self.tr.tr("diag").into_owned();
                let h_ecu = self.tr.tr("ecu").into_owned();
                let h_cafd = self.tr.tr("cafd").into_owned();
                let h_date = self.tr.tr("date").into_owned();

                TableBuilder::new(ui)
                    .id_salt("backups_table")
                    .striped(true)
                    .resizable(true)
                    .vscroll(true)
                    .sense(Sense::click())
                    .cell_layout(Layout::left_to_right(Align::Center))
                    .column(Column::initial(42.0).at_least(36.0))
                    .column(Column::initial(48.0).at_least(40.0))
                    .column(Column::initial(105.0).at_least(60.0))
                    .column(Column::initial(150.0).at_least(100.0))
                    .column(Column::remainder().at_least(95.0))
                    .header(22.0, |mut header| {
                        for title in [&h_src, &h_diag, &h_ecu, &h_cafd, &h_date] {
                            header.col(|ui| {
                                ui.label(RichText::new(title).strong().color(theme::MUTED).size(12.0));
                            });
                        }
                    })
                    .body(|body| {
                        body.rows(22.0, backups_snapshot.len(), |mut row| {
                            let idx = row.index();
                            let b = &backups_snapshot[idx];
                            let is_sel = selected_set.contains(b.path.as_path())
                                || loaded_path == Some(b.path.as_path());
                            row.set_selected(is_sel);

                            let src_txt = if b.is_out { "out" } else { "orig" };
                            let src_col = if b.is_out { theme::OK } else { theme::MUTED };
                            let diag_txt = match b.diag {
                                Some(d) => format!("0x{d:02X}"),
                                None => "-".to_string(),
                            };
                            let cafd_txt = format!("{}_{}", b.cafd, b.ver);

                            row.col(|ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(src_txt).color(src_col).size(12.0),
                                    )
                                    .truncate()
                                    .selectable(false),
                                );
                            });
                            row.col(|ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&diag_txt).monospace().size(12.0),
                                    )
                                    .truncate()
                                    .selectable(false),
                                );
                            });
                            row.col(|ui| {
                                ui.add(
                                    egui::Label::new(RichText::new(&b.ecu).size(12.5))
                                        .truncate()
                                        .selectable(false),
                                );
                            });
                            row.col(|ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&cafd_txt).monospace().size(12.0),
                                    )
                                    .truncate()
                                    .selectable(false),
                                );
                            });
                            row.col(|ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&b.when)
                                            .monospace()
                                            .color(theme::MUTED)
                                            .size(11.5),
                                    )
                                    .truncate()
                                    .selectable(false),
                                );
                            });

                            if row.response().clicked() {
                                clicked_path = Some(b.path.clone());
                            }
                        });
                    });

                if let Some(path) = clicked_path {
                    if ctrl_held {
                        if let Some(pos) = self.selected_backups.iter().position(|p| p == &path) {
                            self.selected_backups.remove(pos);
                        } else {
                            self.selected_backups.push(path);
                        }
                    } else {
                        self.request_load_backup(path);
                    }
                }
            });
    }

    fn ui_details_panel(&mut self, ctx: &egui::Context) {
        egui::SidePanel::right("details")
            .default_width(420.0)
            .min_width(340.0)
            .resizable(true)
            .frame(
                Frame::new()
                    .fill(theme::BG)
                    .stroke(Stroke::new(1.0_f32, theme::BORDER))
                    .inner_margin(Margin::same(8)),
            )
            .show(ctx, |ui| {
                ScrollArea::vertical()
                    .id_salt("details_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        self.ui_selected_param_card(ui);
                        ui.add_space(8.0);
                        self.ui_staged_card(ui);
                    });
            });
    }

    fn ui_selected_param_card(&mut self, ui: &mut egui::Ui) {
        let card = Frame::new()
            .fill(theme::CARD)
            .stroke(Stroke::new(1.0_f32, theme::BORDER))
            .inner_margin(Margin::same(12))
            .corner_radius(CornerRadius::same(4));

        card.show(ui, |ui| {
            ui.set_min_width(ui.available_width());

            let selected_entry = self
                .selected_pk
                .and_then(|pk| self.pk_to_index.get(&pk).copied())
                .map(|i| self.params[i].clone());

            let Some(entry) = selected_entry else {
                ui.label(RichText::new("Selected parameter").strong().size(14.0));
                ui.add_space(6.0);
                ui.label(
                    RichText::new(self.tr.tr("Select a parameter first.").as_ref())
                        .color(theme::MUTED),
                );
                return;
            };

            let pk = entry.func.pk;
            let staged_entry = self.staged.get(&pk).cloned();

            // Title + SYSTEM badge
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(&entry.func.name)
                        .strong()
                        .size(14.5)
                        .color(theme::TEXT),
                );
                if entry.is_protected {
                    Frame::new()
                        .fill(SYSTEM_BADGE_BG)
                        .stroke(Stroke::new(1.0_f32, theme::BAD))
                        .inner_margin(Margin::symmetric(6, 2))
                        .corner_radius(CornerRadius::same(3))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new("SYSTEM - not editable")
                                    .color(theme::BAD)
                                    .strong()
                                    .size(11.0),
                            );
                        });
                }
            });

            ui.add_space(4.0);

            // Metadata lines
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!("CAFD {}", entry.func.cafd))
                        .monospace()
                        .color(theme::MUTED)
                        .size(12.0),
                );
                ui.label(RichText::new("•").color(theme::FAINT));
                ui.label(
                    RichText::new(&entry.group_display)
                        .color(theme::MUTED)
                        .size(12.0),
                );
            });

            let byte_txt = if entry.func.start == entry.func.end {
                format!("byte {}   mask {}", entry.func.start, entry.func.mask)
            } else {
                format!(
                    "byte {}-{}   mask {}",
                    entry.func.start, entry.func.end, entry.func.mask
                )
            };
            ui.label(
                RichText::new(byte_txt)
                    .monospace()
                    .color(theme::MUTED)
                    .size(12.0),
            );

            ui.add_space(6.0);

            // Full untruncated current hex
            let cur_full = entry.cur_hex.as_deref().unwrap_or("?");
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("Current ({}):", entry.cur_label))
                        .color(theme::MUTED)
                        .size(12.0),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.small_button("Copy").clicked() {
                        ui.ctx().copy_text(cur_full.to_string());
                    }
                });
            });
            Frame::new()
                .fill(theme::LOG)
                .stroke(Stroke::new(1.0_f32, theme::BORDER))
                .inner_margin(Margin::symmetric(8, 5))
                .corner_radius(CornerRadius::same(3))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ScrollArea::vertical()
                        .id_salt(("cur_hex_scroll", pk))
                        .max_height(68.0)
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(cur_full).monospace().color(theme::TEXT),
                                )
                                .wrap_mode(egui::TextWrapMode::Wrap),
                            );
                        });
                });

            // Staged hex if modified
            if let Some(st) = &staged_entry {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!("Staged ({}):", st.label))
                        .color(theme::WARN)
                        .strong()
                        .size(12.0),
                );
                Frame::new()
                    .fill(STAGED_ROW_BG)
                    .stroke(Stroke::new(1.0_f32, theme::WARN))
                    .inner_margin(Margin::symmetric(8, 5))
                    .corner_radius(CornerRadius::same(3))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ScrollArea::vertical()
                            .id_salt(("staged_hex_scroll", pk))
                            .max_height(68.0)
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&st.hex)
                                            .monospace()
                                            .color(theme::WARN),
                                    )
                                    .wrap_mode(egui::TextWrapMode::Wrap),
                                );
                            });
                    });
            }

            // Full comment & hint
            if !entry.func.comment.is_empty() {
                ui.add_space(6.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(&entry.func.comment)
                            .color(theme::TEXT)
                            .size(12.0),
                    )
                    .wrap(),
                );
            }
            if !entry.func.hint.is_empty() {
                ui.add_space(3.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("driven by {}", entry.func.hint))
                            .color(theme::MUTED)
                            .italics()
                            .size(12.0),
                    )
                    .wrap(),
                );
            }

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(4.0);

            // Allowed Values list
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Allowed Values (* = current, click to stage)")
                        .strong()
                        .size(12.5),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{}", self.selected_values.len()))
                            .color(theme::MUTED)
                            .size(12.0),
                    );
                });
            });
            ui.add_space(3.0);

            let mut clicked_val: Option<(String, String)> = None;
            let vals = self.selected_values.clone();
            let h_hex = self.tr.tr("hex").into_owned();
            let h_label = self.tr.tr("label").into_owned();

            if vals.is_empty() {
                ui.label(
                    RichText::new("(No predefined values in CAFD; use Custom hex below)")
                        .color(theme::MUTED)
                        .size(12.0),
                );
            } else {
                let table_h = (vals.len() as f32 * 22.0 + 26.0).clamp(72.0, 170.0);
                ui.push_id(("allowed_values_box", pk), |ui| {
                    Frame::new()
                        .fill(theme::LOG)
                        .stroke(Stroke::new(1.0_f32, theme::BORDER))
                        .inner_margin(Margin::same(2))
                        .corner_radius(CornerRadius::same(3))
                        .show(ui, |ui| {
                            TableBuilder::new(ui)
                                .id_salt(("allowed_values_table", pk))
                                .striped(true)
                                .resizable(true)
                                .vscroll(true)
                                .max_scroll_height(table_h)
                                .sense(if entry.is_protected {
                                    Sense::hover()
                                } else {
                                    Sense::click()
                                })
                                .cell_layout(Layout::left_to_right(Align::Center))
                                .column(Column::initial(30.0).at_least(24.0))
                                .column(Column::initial(92.0).at_least(60.0))
                                .column(Column::remainder().at_least(100.0))
                                .column(Column::initial(36.0).at_least(32.0))
                                .header(20.0, |mut header| {
                                    header.col(|ui| {
                                        ui.label(
                                            RichText::new("idx")
                                                .strong()
                                                .color(theme::MUTED)
                                                .size(11.5),
                                        );
                                    });
                                    header.col(|ui| {
                                        ui.label(
                                            RichText::new(&h_hex)
                                                .strong()
                                                .color(theme::MUTED)
                                                .size(11.5),
                                        );
                                    });
                                    header.col(|ui| {
                                        ui.label(
                                            RichText::new(&h_label)
                                                .strong()
                                                .color(theme::MUTED)
                                                .size(11.5),
                                        );
                                    });
                                    header.col(|ui| {
                                        ui.label(
                                            RichText::new("def")
                                                .strong()
                                                .color(theme::MUTED)
                                                .size(11.5),
                                        );
                                    });
                                })
                                .body(|body| {
                                    body.rows(21.0, vals.len(), |mut row| {
                                        let v = &vals[row.index()];
                                        let is_cur = entry.cur_hex.as_deref() == Some(v.hex.as_str());
                                        let is_st = staged_entry
                                            .as_ref()
                                            .is_some_and(|s| s.hex == v.hex);

                                        if is_st {
                                            row.set_selected(true);
                                        }

                                        let text_col = if entry.is_protected {
                                            theme::FAINT
                                        } else if is_st {
                                            theme::WARN
                                        } else if is_cur {
                                            theme::OK
                                        } else {
                                            theme::TEXT
                                        };

                                        row.col(|ui| {
                                            if is_cur && !is_st {
                                                ui.painter().rect_filled(
                                                    ui.max_rect().expand2(Vec2::new(4.0, 0.0)),
                                                    0.0,
                                                    SELECTED_VAL_BG,
                                                );
                                            }
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(format!("{}", v.idx))
                                                        .monospace()
                                                        .color(theme::MUTED)
                                                        .size(11.5),
                                                )
                                                .selectable(false),
                                            );
                                        });
                                        row.col(|ui| {
                                            if is_cur && !is_st {
                                                ui.painter().rect_filled(
                                                    ui.max_rect().expand2(Vec2::new(4.0, 0.0)),
                                                    0.0,
                                                    SELECTED_VAL_BG,
                                                );
                                            }
                                            let prefix = if is_cur { "* " } else { "  " };
                                            let disp = format!("{prefix}{}", short_hex(&v.hex, 24));
                                            let resp = ui.add(
                                                egui::Label::new(
                                                    RichText::new(disp)
                                                        .monospace()
                                                        .color(text_col)
                                                        .size(11.5),
                                                )
                                                .truncate()
                                                .selectable(false),
                                            );
                                            if v.hex.len() > 24 {
                                                resp.on_hover_text(&v.hex);
                                            }
                                        });
                                        row.col(|ui| {
                                            if is_cur && !is_st {
                                                ui.painter().rect_filled(
                                                    ui.max_rect().expand2(Vec2::new(4.0, 0.0)),
                                                    0.0,
                                                    SELECTED_VAL_BG,
                                                );
                                            }
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(&v.label)
                                                        .color(text_col)
                                                        .size(12.0),
                                                )
                                                .truncate()
                                                .selectable(false),
                                            );
                                        });
                                        row.col(|ui| {
                                            if is_cur && !is_st {
                                                ui.painter().rect_filled(
                                                    ui.max_rect().expand2(Vec2::new(4.0, 0.0)),
                                                    0.0,
                                                    SELECTED_VAL_BG,
                                                );
                                            }
                                            if v.is_default {
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new("def")
                                                            .color(theme::MUTED)
                                                            .size(11.0),
                                                    )
                                                    .selectable(false),
                                                );
                                            }
                                        });

                                        if !entry.is_protected && row.response().clicked() {
                                            clicked_val = Some((v.hex.clone(), v.label.clone()));
                                        }
                                    });
                                });
                        });
                });
            }

            if let Some((vhex, vlab)) = clicked_val {
                self.stage_hex(pk, &vhex, Some(vlab));
            }

            ui.add_space(8.0);

            // Custom hex input
            ui.label(
                RichText::new(
                    self.tr
                        .tr("Custom value (hex, e.g. 01000B5A... or 01, 00, 0B, 5A, ...)")
                        .as_ref(),
                )
                .color(theme::MUTED)
                .size(12.0),
            );
            let mut enter_pressed = false;
            ui.add_enabled_ui(!entry.is_protected, |ui| {
                let resp = ui.add(
                    TextEdit::singleline(&mut self.custom_hex_input)
                        .font(egui::TextStyle::Monospace)
                        .desired_width(f32::INFINITY)
                        .hint_text("01 or 01, 00, 0B, 5A"),
                );
                if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    enter_pressed = true;
                }
                ui.checkbox(
                    &mut self.allow_custom_outside_list,
                    self.tr
                        .tr("allow values outside the CAFD's list")
                        .as_ref(),
                );
            });

            let mut do_stage_custom = enter_pressed;
            let mut do_reset_field = false;
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(!entry.is_protected, theme::secondary_button("Stage hex"))
                    .clicked()
                {
                    do_stage_custom = true;
                }
                let is_staged = self.staged.contains_key(&pk);
                if ui
                    .add_enabled(is_staged, theme::secondary_button("Reset this field"))
                    .clicked()
                {
                    do_reset_field = true;
                }
            });

            if do_stage_custom {
                self.stage_custom_input();
            }
            if do_reset_field {
                self.unstage_pk(pk);
            }

            // Stage feedback message
            if let Some((kind, msg)) = &self.stage_feedback {
                ui.add_space(4.0);
                let col = match kind {
                    FeedbackKind::Ok => theme::OK,
                    FeedbackKind::Error => theme::BAD,
                    FeedbackKind::Info => theme::MUTED,
                };
                ui.add(egui::Label::new(RichText::new(msg).color(col).size(12.0)).wrap());
            }
        });
    }

    fn ui_staged_card(&mut self, ui: &mut egui::Ui) {
        let card = Frame::new()
            .fill(theme::CARD)
            .stroke(Stroke::new(1.0_f32, theme::BORDER))
            .inner_margin(Margin::same(12))
            .corner_radius(CornerRadius::same(4));

        card.show(ui, |ui| {
            ui.set_min_width(ui.available_width());

            let staged_count = self.staged.len();
            let mut do_clear_staged = false;
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("{staged_count} staged change(s)"))
                        .strong()
                        .size(14.0)
                        .color(if staged_count > 0 {
                            theme::WARN
                        } else {
                            theme::TEXT
                        }),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add_enabled(staged_count > 0, theme::secondary_button("Clear staged"))
                        .clicked()
                    {
                        do_clear_staged = true;
                    }
                });
            });

            if do_clear_staged {
                self.clear_staged();
            }

            ui.add_space(4.0);

            let mut jump_pk: Option<i64> = None;
            let mut remove_pk: Option<i64> = None;

            if self.staged.is_empty() {
                ui.label(
                    RichText::new("No changes staged for the loaded backup.")
                        .color(theme::MUTED)
                        .size(12.0),
                );
            } else {
                let staged_items: Vec<(i64, String, String, String, String)> = self
                    .staged
                    .iter()
                    .filter_map(|(&pk, st)| {
                        let idx = *self.pk_to_index.get(&pk)?;
                        let p = &self.params[idx];
                        Some((
                            pk,
                            p.group_display.clone(),
                            p.func.name.clone(),
                            p.cur_hex.clone().unwrap_or_else(|| "?".to_string()),
                            st.hex.clone(),
                        ))
                    })
                    .collect();

                Frame::new()
                    .fill(theme::LOG)
                    .stroke(Stroke::new(1.0_f32, theme::BORDER))
                    .inner_margin(Margin::same(6))
                    .corner_radius(CornerRadius::same(3))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ScrollArea::vertical()
                            .id_salt("staged_changes_list")
                            .max_height(135.0)
                            .show(ui, |ui| {
                                for (pk, grp, name, old_h, new_h) in &staged_items {
                                    ui.horizontal(|ui| {
                                        let label = format!(
                                            "{grp} / {name}: {} -> {}",
                                            short_hex(old_h, 20),
                                            short_hex(new_h, 20)
                                        );
                                        let is_sel = self.selected_pk == Some(*pk);
                                        if ui
                                            .selectable_label(
                                                is_sel,
                                                RichText::new(label)
                                                    .monospace()
                                                    .size(11.5)
                                                    .color(theme::WARN),
                                            )
                                            .clicked()
                                        {
                                            jump_pk = Some(*pk);
                                        }
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                if ui
                                                    .small_button("×")
                                                    .on_hover_text(self.tr.tr("Remove").as_ref())
                                                    .clicked()
                                                {
                                                    remove_pk = Some(*pk);
                                                }
                                            },
                                        );
                                    });
                                }
                            });
                    });
            }

            if let Some(pk) = jump_pk {
                self.jump_to_param(pk);
            }
            if let Some(pk) = remove_pk {
                self.unstage_pk(pk);
            }

            ui.add_space(6.0);
            ui.label(
                RichText::new(
                    self.tr
                        .tr("Note (saved in the .txt log next to the new backup)")
                        .as_ref(),
                )
                .color(theme::MUTED)
                .size(12.0),
            );
            ui.add(
                TextEdit::singleline(&mut self.note)
                    .desired_width(f32::INFINITY)
                    .hint_text("Optional note..."),
            );

            ui.add_space(8.0);
            let can_write =
                self.loaded_backup.is_some() && !self.staged.is_empty() && !self.busy;
            if ui
                .add_enabled(
                    can_write,
                    theme::accent_button(&self.tr.tr("Write new backup"))
                        .min_size(Vec2::new(ui.available_width(), 36.0)),
                )
                .clicked()
            {
                self.modal = Some(ActiveModal::ConfirmWrite);
            }

            ui.add_space(6.0);
            ui.add(
                egui::Label::new(
                    RichText::new(
                        self.tr
                            .tr("New backups keep the source backup's signature block. Restore one low-risk change first (see docs/BC_EDITOR.md). Originals are never modified.")
                            .as_ref(),
                    )
                    .color(theme::BAD)
                    .size(11.5),
                )
                .wrap(),
            );
        });
    }

    fn ui_center_panel(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(Frame::new().fill(theme::BG).inner_margin(Margin::same(8)))
            .show(ctx, |ui| {
                // Filter bar
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;

                    ui.label(RichText::new(self.tr.tr("Search").as_ref()).color(theme::MUTED));
                    let search_resp = ui.add(
                        TextEdit::singleline(&mut self.search_query)
                            .desired_width(210.0)
                            .hint_text("name, group, hex, label..."),
                    );
                    if search_resp.changed() {
                        self.filter_dirty = true;
                    }
                    if !self.search_query.is_empty() && ui.small_button("×").clicked() {
                        self.search_query.clear();
                        self.filter_dirty = true;
                    }

                    ui.label(RichText::new(self.tr.tr("Group").as_ref()).color(theme::MUTED));
                    let current_group_label = if self.selected_group.is_empty() {
                        "All groups".to_string()
                    } else {
                        self.selected_group.clone()
                    };
                    egui::ComboBox::from_id_salt("group_filter_combo")
                        .width(200.0)
                        .selected_text(current_group_label)
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_value(
                                    &mut self.selected_group,
                                    String::new(),
                                    "All groups",
                                )
                                .changed()
                            {
                                self.filter_dirty = true;
                            }
                            for g in &self.groups {
                                if ui
                                    .selectable_value(&mut self.selected_group, g.clone(), g)
                                    .changed()
                                {
                                    self.filter_dirty = true;
                                }
                            }
                        });

                    if ui
                        .checkbox(&mut self.named_only, self.tr.tr("named only").as_ref())
                        .changed()
                    {
                        self.filter_dirty = true;
                    }
                    if ui
                        .checkbox(&mut self.staged_only, self.tr.tr("staged only").as_ref())
                        .changed()
                    {
                        self.filter_dirty = true;
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let count_txt = if self.loaded_backup.is_some() {
                            format!("{} / {}", self.filtered_indices.len(), self.params.len())
                        } else {
                            String::new()
                        };
                        ui.label(RichText::new(count_txt).color(theme::MUTED).size(12.0));
                    });
                });

                if self.filter_dirty {
                    self.rebuild_filtered_indices();
                }

                ui.add_space(6.0);

                if self.loaded_backup.is_none() {
                    ui.centered_and_justified(|ui| {
                        ui.label(
                            RichText::new(
                                self.tr.tr("Select a backup on the left.").as_ref(),
                            )
                            .color(theme::MUTED)
                            .size(15.0),
                        );
                    });
                    return;
                }

                // Virtualized parameter table (handles 5,000+ rows at 60 FPS)
                let mut clicked_pk: Option<i64> = None;
                let scroll_row = self.scroll_to_filtered_row.take();

                let mut builder = TableBuilder::new(ui)
                    .id_salt("params_table")
                    .striped(true)
                    .resizable(true)
                    .vscroll(true)
                    .sense(Sense::click())
                    .cell_layout(Layout::left_to_right(Align::Center))
                    .column(Column::initial(160.0).at_least(80.0))
                    .column(Column::initial(225.0).at_least(100.0))
                    .column(Column::initial(118.0).at_least(75.0))
                    .column(Column::initial(155.0).at_least(75.0))
                    .column(Column::remainder().at_least(140.0));

                if let Some(row_idx) = scroll_row {
                    builder = builder.scroll_to_row(row_idx, Some(Align::Center));
                }

                let h_grp = self.tr.tr("Group").into_owned();
                let h_func = self.tr.tr("name").into_owned();
                let h_hex = self.tr.tr("hex").into_owned();
                let h_val = self.tr.tr("value").into_owned();

                builder
                    .header(24.0, |mut header| {
                        header.col(|ui| {
                            ui.label(RichText::new(&h_grp).strong().color(theme::MUTED).size(12.0));
                        });
                        header.col(|ui| {
                            ui.label(
                                RichText::new(&h_func)
                                    .strong()
                                    .color(theme::MUTED)
                                    .size(12.0),
                            );
                        });
                        header.col(|ui| {
                            ui.label(
                                RichText::new("Byte / mask")
                                    .strong()
                                    .color(theme::MUTED)
                                    .size(12.0),
                            );
                        });
                        header.col(|ui| {
                            ui.label(RichText::new(&h_hex).strong().color(theme::MUTED).size(12.0));
                        });
                        header.col(|ui| {
                            ui.label(RichText::new(&h_val).strong().color(theme::MUTED).size(12.0));
                        });
                    })
                    .body(|body| {
                        body.rows(22.0, self.filtered_indices.len(), |mut row| {
                            let param_idx = self.filtered_indices[row.index()];
                            let entry = &self.params[param_idx];
                            let pk = entry.func.pk;
                            let staged = self.staged.get(&pk);
                            let is_staged = staged.is_some();
                            let is_sel = self.selected_pk == Some(pk);

                            row.set_selected(is_sel);

                            let text_col = if is_staged {
                                theme::WARN
                            } else if entry.is_protected {
                                theme::FAINT
                            } else {
                                theme::TEXT
                            };
                            let muted_col = if is_staged {
                                theme::WARN
                            } else if entry.is_protected {
                                theme::FAINT
                            } else {
                                theme::MUTED
                            };

                            let paint_staged = |ui: &mut egui::Ui| {
                                if is_staged && !is_sel {
                                    ui.painter().rect_filled(
                                        ui.max_rect().expand2(Vec2::new(4.0, 0.0)),
                                        0.0,
                                        STAGED_ROW_BG,
                                    );
                                }
                            };

                            // Col 1: Group
                            row.col(|ui| {
                                paint_staged(ui);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&entry.group_display)
                                            .color(muted_col)
                                            .size(12.0),
                                    )
                                    .truncate()
                                    .selectable(false),
                                );
                            });

                            // Col 2: Function
                            row.col(|ui| {
                                paint_staged(ui);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&entry.func.name)
                                            .color(text_col)
                                            .size(12.5),
                                    )
                                    .truncate()
                                    .selectable(false),
                                );
                            });

                            // Col 3: Byte / mask
                            row.col(|ui| {
                                paint_staged(ui);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&entry.byte_mask_display)
                                            .monospace()
                                            .color(muted_col)
                                            .size(11.5),
                                    )
                                    .truncate()
                                    .selectable(false),
                                );
                            });

                            // Col 4: Hex (shows old -> new when staged)
                            row.col(|ui| {
                                paint_staged(ui);
                                let hex_disp = match staged {
                                    Some(st) => format!(
                                        "{} -> {}",
                                        short_hex(entry.cur_hex.as_deref().unwrap_or("?"), 36),
                                        short_hex(&st.hex, 36)
                                    ),
                                    None => {
                                        short_hex(entry.cur_hex.as_deref().unwrap_or("?"), 96)
                                    }
                                };
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(hex_disp)
                                            .monospace()
                                            .color(text_col)
                                            .size(12.0),
                                    )
                                    .truncate()
                                    .selectable(false),
                                );
                            });

                            // Col 5: Value label (shows old -> new when staged)
                            row.col(|ui| {
                                paint_staged(ui);
                                let val_disp = match staged {
                                    Some(st) => format!("{} -> {}", entry.cur_label, st.label),
                                    None => entry.cur_label.clone(),
                                };
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(val_disp).color(text_col).size(12.0),
                                    )
                                    .truncate()
                                    .selectable(false),
                                );
                            });

                            if row.response().clicked() {
                                clicked_pk = Some(pk);
                            }
                        });
                    });

                if let Some(pk) = clicked_pk {
                    self.select_param(pk);
                }
            });
    }

    fn ui_modal(&mut self, ctx: &egui::Context) {
        if self.modal.is_none() {
            return;
        }

        let esc = ctx.input(|i| i.key_pressed(Key::Escape));
        let mut close_modal = false;
        let mut confirm_discard_path: Option<PathBuf> = None;
        let mut confirm_write = false;

        // Dim backdrop behind modal
        let screen = ctx.screen_rect();
        egui::Area::new(egui::Id::new("modal_backdrop"))
            .order(egui::Order::Middle)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (rect, _) = ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter()
                    .rect_filled(rect, 0.0, Color32::from_black_alpha(150));
            });

        match self.modal.as_ref().unwrap() {
            ActiveModal::Info { title, body } => {
                let title = title.clone();
                let body = body.clone();
                egui::Window::new(&title)
                    .order(egui::Order::Foreground)
                    .collapsible(false)
                    .resizable(true)
                    .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                    .default_width(560.0)
                    .show(ctx, |ui| {
                        ScrollArea::vertical().max_height(380.0).show(ui, |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&body).monospace().size(12.5),
                                )
                                .wrap(),
                            );
                        });
                        ui.add_space(10.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.add(theme::secondary_button("OK")).clicked() || esc {
                                close_modal = true;
                            }
                        });
                    });
            }
            ActiveModal::Error { title, body } => {
                let title = title.clone();
                let body = body.clone();
                egui::Window::new(&title)
                    .order(egui::Order::Foreground)
                    .collapsible(false)
                    .resizable(true)
                    .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                    .default_width(560.0)
                    .show(ctx, |ui| {
                        ScrollArea::vertical().max_height(380.0).show(ui, |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&body).color(theme::BAD).size(13.0),
                                )
                                .wrap(),
                            );
                        });
                        ui.add_space(10.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.add(theme::secondary_button("Close")).clicked() || esc {
                                close_modal = true;
                            }
                        });
                    });
            }
            ActiveModal::ConfirmDiscard { pending_path } => {
                let pending = pending_path.clone();
                let msg = self
                    .tr
                    .tr(&format!(
                        "{} staged change(s) belong to the loaded backup. Discard them?",
                        self.staged.len()
                    ))
                    .into_owned();
                egui::Window::new(self.tr.tr("Discard staged changes?").as_ref())
                    .order(egui::Order::Foreground)
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                    .default_width(440.0)
                    .show(ctx, |ui| {
                        ui.add(egui::Label::new(msg).wrap());
                        ui.add_space(12.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.add(theme::accent_button("Discard")).clicked() {
                                confirm_discard_path = Some(pending);
                                close_modal = true;
                            }
                            if ui.add(theme::secondary_button("Cancel")).clicked() || esc {
                                close_modal = true;
                            }
                        });
                    });
            }
            ActiveModal::ConfirmWrite => {
                let src_name = self
                    .loaded_backup
                    .as_ref()
                    .and_then(|b| b.path().file_name())
                    .and_then(|n| n.to_str())
                    .unwrap_or("?")
                    .to_string();
                let summary_lines: Vec<String> = self
                    .staged
                    .iter()
                    .filter_map(|(&pk, st)| {
                        let idx = *self.pk_to_index.get(&pk)?;
                        let p = &self.params[idx];
                        Some(format!(
                            "{}/{}: {} -> {}",
                            p.func.addr,
                            p.func.name,
                            short_hex(p.cur_hex.as_deref().unwrap_or("?"), 48),
                            short_hex(&st.hex, 48)
                        ))
                    })
                    .collect();

                egui::Window::new(self.tr.tr("Write new backup?").as_ref())
                    .order(egui::Order::Foreground)
                    .collapsible(false)
                    .resizable(true)
                    .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                    .default_width(560.0)
                    .show(ctx, |ui| {
                        ui.label(
                            RichText::new(format!("Source: {src_name}"))
                                .strong()
                                .color(theme::TEXT),
                        );
                        if !self.note.trim().is_empty() {
                            ui.label(
                                RichText::new(format!("Note: {}", self.note.trim()))
                                    .color(theme::MUTED),
                            );
                        }
                        ui.add_space(6.0);
                        Frame::new()
                            .fill(theme::LOG)
                            .stroke(Stroke::new(1.0_f32, theme::BORDER))
                            .inner_margin(Margin::same(8))
                            .corner_radius(CornerRadius::same(3))
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                                    for line in &summary_lines {
                                        ui.label(
                                            RichText::new(line)
                                                .monospace()
                                                .color(theme::WARN)
                                                .size(12.0),
                                        );
                                    }
                                });
                            });
                        ui.add_space(8.0);
                        ui.add(
                            egui::Label::new(
                                self.tr
                                    .tr(r"A NEW backup is written to out\ (the source is not changed). Continue?")
                                    .as_ref(),
                            )
                            .wrap(),
                        );
                        ui.add_space(10.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(theme::accent_button(&self.tr.tr("Write new backup")))
                                .clicked()
                            {
                                confirm_write = true;
                                close_modal = true;
                            }
                            if ui.add(theme::secondary_button("Cancel")).clicked() || esc {
                                close_modal = true;
                            }
                        });
                    });
            }
            ActiveModal::Diff {
                header_a,
                header_b,
                entries,
            } => {
                let header_a = header_a.clone();
                let header_b = header_b.clone();
                let entries = entries.clone();
                let modal_w = (screen.width() - 80.0).clamp(760.0, 1280.0);
                let modal_h = (screen.height() - 100.0).clamp(400.0, 680.0);

                egui::Window::new(self.tr.tr("Diff").as_ref())
                    .order(egui::Order::Foreground)
                    .collapsible(false)
                    .resizable(true)
                    .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                    .default_size(Vec2::new(modal_w, modal_h))
                    .show(ctx, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new("Backup 1:").strong().color(theme::MUTED));
                            ui.label(RichText::new(&header_a).monospace().size(12.0));
                            ui.label(RichText::new("   vs   ").color(theme::FAINT));
                            ui.label(RichText::new("Backup 2:").strong().color(theme::MUTED));
                            ui.label(RichText::new(&header_b).monospace().size(12.0));
                        });
                        ui.label(
                            RichText::new(format!("{} parameter(s) differ", entries.len()))
                                .color(theme::OK)
                                .size(12.5),
                        );
                        ui.add_space(6.0);

                        if entries.is_empty() {
                            ui.label(
                                RichText::new("No differences found between these two backups.")
                                    .color(theme::MUTED),
                            );
                        } else {
                            let table_h = (ui.available_height() - 44.0).max(180.0);
                            TableBuilder::new(ui)
                                .id_salt("diff_modal_table")
                                .striped(true)
                                .resizable(true)
                                .vscroll(true)
                                .max_scroll_height(table_h)
                                .cell_layout(Layout::left_to_right(Align::Center))
                                .column(Column::initial(150.0).at_least(80.0))
                                .column(Column::initial(200.0).at_least(100.0))
                                .column(Column::initial(120.0).at_least(70.0))
                                .column(Column::initial(180.0).at_least(100.0))
                                .column(Column::initial(120.0).at_least(70.0))
                                .column(Column::remainder().at_least(120.0))
                                .header(22.0, |mut header| {
                                    for title in [
                                        "Group", "Function", "Hex 1", "Value 1", "Hex 2", "Value 2",
                                    ] {
                                        header.col(|ui| {
                                            ui.label(
                                                RichText::new(title)
                                                    .strong()
                                                    .color(theme::MUTED)
                                                    .size(12.0),
                                            );
                                        });
                                    }
                                })
                                .body(|body| {
                                    body.rows(22.0, entries.len(), |mut row| {
                                        let d = &entries[row.index()];
                                        let grp = if d.func.group.is_empty() {
                                            d.func.addr.clone()
                                        } else {
                                            format!("{} {}", d.func.addr, d.func.group)
                                        };
                                        let fname = if d.is_system {
                                            format!("{} [SYSTEM]", d.func.name)
                                        } else {
                                            d.func.name.clone()
                                        };
                                        let h1 = d.old_hex.as_deref().unwrap_or("?");
                                        let h2 = d.new_hex.as_deref().unwrap_or("?");
                                        let col = if d.is_system {
                                            theme::FAINT
                                        } else {
                                            theme::TEXT
                                        };

                                        row.col(|ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(&grp)
                                                        .color(theme::MUTED)
                                                        .size(12.0),
                                                )
                                                .truncate(),
                                            );
                                        });
                                        row.col(|ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(&fname).color(col).size(12.0),
                                                )
                                                .truncate(),
                                            );
                                        });
                                        row.col(|ui| {
                                            let r = ui.add(
                                                egui::Label::new(
                                                    RichText::new(short_hex(h1, 48))
                                                        .monospace()
                                                        .color(col)
                                                        .size(11.5),
                                                )
                                                .truncate(),
                                            );
                                            if h1.len() > 48 {
                                                r.on_hover_text(h1);
                                            }
                                        });
                                        row.col(|ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(&d.old_label)
                                                        .color(col)
                                                        .size(12.0),
                                                )
                                                .truncate(),
                                            );
                                        });
                                        row.col(|ui| {
                                            let r = ui.add(
                                                egui::Label::new(
                                                    RichText::new(short_hex(h2, 48))
                                                        .monospace()
                                                        .color(if d.is_system {
                                                            theme::FAINT
                                                        } else {
                                                            theme::WARN
                                                        })
                                                        .size(11.5),
                                                )
                                                .truncate(),
                                            );
                                            if h2.len() > 48 {
                                                r.on_hover_text(h2);
                                            }
                                        });
                                        row.col(|ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(&d.new_label)
                                                        .color(if d.is_system {
                                                            theme::FAINT
                                                        } else {
                                                            theme::WARN
                                                        })
                                                        .size(12.0),
                                                )
                                                .truncate(),
                                            );
                                        });
                                    });
                                });
                        }

                        ui.add_space(8.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.add(theme::secondary_button("Close")).clicked() || esc {
                                close_modal = true;
                            }
                        });
                    });
            }
        }

        if close_modal {
            self.modal = None;
        }
        if let Some(path) = confirm_discard_path {
            self.staged.clear();
            self.selected_backups = vec![path.clone()];
            self.load_backup(&path);
        }
        if confirm_write {
            self.execute_write_new();
        }
    }
}

impl eframe::App for BackupEditorApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_background();
        self.ui_toolbar(ctx);
        self.ui_backups_panel(ctx);
        self.ui_details_panel(ctx);
        self.ui_center_panel(ctx);
        self.ui_modal(ctx);
    }
}

/// Return `true` when `name` is an auto-generated placeholder name (e.g. `3000_0_0_1` or
/// `<group>_B0_FF`), matching `ocm/bc_gui.py`'s "named only" filter.
fn is_placeholder_name(name: &str, group: &str, addr: &str) -> bool {
    let prefix = if group.is_empty() { addr } else { group };
    name.starts_with(&format!("{prefix}_")) || name.starts_with(&format!("{addr}_"))
}

/// Shorten long hex blocks in tables; the details pane always shows full untruncated hex.
fn short_hex(h: &str, max_chars: usize) -> String {
    if h.len() <= max_chars {
        h.to_string()
    } else {
        let end = h
            .char_indices()
            .nth(max_chars)
            .map(|(i, _)| i)
            .unwrap_or(h.len());
        format!("{}\u{2026}", &h[..end])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_hex_truncates_only_above_limit() {
        assert_eq!(short_hex("010203", 96), "010203");
        let exact = "AA".repeat(48);
        assert_eq!(exact.len(), 96);
        assert_eq!(short_hex(&exact, 96), exact);

        let long = "AB".repeat(50);
        let s = short_hex(&long, 96);
        assert!(s.ends_with('\u{2026}'));
        assert_eq!(s.chars().count(), 97);
    }

    #[test]
    fn placeholder_detection_matches_bc_gui() {
        assert!(is_placeholder_name("3000_0_0_1", "", "3000"));
        assert!(is_placeholder_name("3000_B0_FF", "HMI_SPEECH", "3000"));
        assert!(is_placeholder_name("HMI_SPEECH_0_1", "HMI_SPEECH", "3000"));
        assert!(!is_placeholder_name("VIDEO_IN_MOTION", "HMI_SPEECH", "3000"));
    }
}
