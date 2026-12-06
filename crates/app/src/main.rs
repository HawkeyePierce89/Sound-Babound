#![cfg_attr(windows, windows_subsystem = "windows")]

mod actions;
mod app;
mod cli;
mod config;
mod config_edit;
mod controller;
mod hotkey_capture;
mod hotkeys;
mod icon;
mod install;
mod instance;
mod lifecycle;
mod logging;
mod mic_report;
mod paths;
mod platform;
mod presence;
mod sound_list;
#[cfg(test)]
mod test_support;
mod tray;
mod tray_menu;
mod virtual_mic;
mod window;

use std::process::ExitCode;

use clap::Parser;

use crate::cli::{Cli, Command};

fn main() -> anyhow::Result<ExitCode> {
    // Any argument means CLI mode (including --help and --version): attach to
    // the launching terminal on Windows so the output is visible there.
    if std::env::args_os().len() > 1 {
        platform::attach_parent_console();
    }
    let cli = Cli::parse();
    logging::init();
    tracing::debug!(engine = babound_engine::VERSION, "starting");

    match cli.command {
        None => app::run().map(|()| ExitCode::SUCCESS),
        Some(Command::Play {
            file,
            output_only,
            master_gain,
            gain,
        }) => {
            let gains = cli::PlayGains {
                master: master_gain,
                sound: gain,
            };
            cli::run_play(file, output_only, gains).map(|()| ExitCode::SUCCESS)
        }
        Some(Command::MicCheck) => cli::run_mic_check(),
    }
}
