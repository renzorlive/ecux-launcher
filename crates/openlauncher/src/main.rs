#![cfg_attr(not(test), windows_subsystem = "windows")]

mod cli;
mod gui_backup_editor;
mod gui_launcher;
mod i18n;
mod theme;

use clap::Parser;

#[cfg(windows)]
fn maybe_attach_parent_console() {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Console::{
        AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
    };
    unsafe {
        let out_h = GetStdHandle(STD_OUTPUT_HANDLE);
        let err_h = GetStdHandle(STD_ERROR_HANDLE);
        let out_missing = out_h.is_null() || out_h == INVALID_HANDLE_VALUE;
        let err_missing = err_h.is_null() || err_h == INVALID_HANDLE_VALUE;
        // Only attach when stdout/stderr are not already redirected (e.g. by Java ProcessBuilder
        // writing to runtime_defs.log or shell pipes), so redirected handles are never clobbered.
        if out_missing && err_missing {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

#[cfg(not(windows))]
fn maybe_attach_parent_console() {}

fn main() {
    let has_args = std::env::args_os().len() > 1;
    if has_args {
        maybe_attach_parent_console();
    }

    let parsed = match cli::Cli::try_parse() {
        Ok(c) => c,
        Err(e) => {
            // Ensure clap help/error output is visible even if called with --help / -h.
            let _ = e.print();
            std::process::exit(e.exit_code());
        }
    };

    match parsed.command {
        None => {
            if let Err(e) = gui_launcher::run_launcher() {
                maybe_attach_parent_console();
                eprintln!("OpenLauncher failed: {e:#}");
                std::process::exit(1);
            }
        }
        Some(cli::Command::BackupEditor) => {
            if let Err(e) = gui_backup_editor::run_backup_editor() {
                maybe_attach_parent_console();
                eprintln!("BimmerCode Backup Editor failed: {e:#}");
                std::process::exit(1);
            }
        }
        Some(cmd) => {
            let code = match cli::run_cli(cmd) {
                Ok(rc) => rc,
                Err(e) => {
                    eprintln!("error: {e:#}");
                    1
                }
            };
            std::process::exit(code);
        }
    }
}
