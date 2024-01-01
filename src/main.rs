#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
use clap::{Parser, Subcommand};
use std::path::PathBuf;

mod analysis;
mod gui;
mod io;
mod openvr;
mod overlay;
mod parse;
mod recorder;
mod selftest;
mod steamvr;

#[derive(Parser)]
#[command(name = "benchmark-your-friends", about = "VRChat avatar show/hide <-> SteamVR frametime impact tool (Rust)")]
struct Cli {
    #[arg(long, help = "config.json path (default: <app dir>/config.json; GUI mode)")]
    config: Option<PathBuf>,

    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    Record {
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long)]
        log_dir: Option<PathBuf>,
        #[arg(long)]
        log: Option<PathBuf>,
        #[arg(long, default_value = "beginning")]
        log_start: String,
        #[arg(long)]
        tz_offset: Option<f64>,
        #[arg(long, default_value_t = 0.03)]
        poll: f64,
        #[arg(long)]
        openvr_dll: Option<PathBuf>,
        #[arg(long, default_value_t = false)]
        no_openvr: bool,
        #[arg(long, default_value_t = 10.0)]
        status_every: f64,
        #[arg(long, default_value_t = false)]
        verbose: bool,
        #[arg(long, default_value_t = false)]
        quiet: bool,
        #[arg(long)]
        duration: Option<f64>,
    },
    Analyze {
        #[arg(long)]
        session: Option<PathBuf>,
        #[arg(long)]
        out_dir: Option<PathBuf>,
        #[arg(long, default_value = "frame,gpu,cpu")]
        metrics: String,
        #[arg(long, default_value_t = 3.0)]
        settle: f64,
        #[arg(long, default_value_t = 5.0)]
        fixed_window: f64,
        #[arg(long, default_value_t = 30.0)]
        window: f64,
        #[arg(long, default_value_t = 3.0)]
        gap_min: f64,
        #[arg(long, default_value_t = 5.0)]
        trim_k: f64,
        #[arg(long, default_value_t = 2.0)]
        contam_margin: f64,
        #[arg(long, default_value_t = 3.0)]
        world_margin: f64,
        #[arg(long, default_value_t = 3.0)]
        spike: f64,
        #[arg(long, default_value_t = 10.0)]
        max_win: f64,
        #[arg(long, default_value_t = 0.0)]
        event_lag: f64,
        #[arg(long, default_value_t = false)]
        detail: bool,
    },
    Probe {
        #[arg(long)]
        openvr_dll: Option<PathBuf>,
        #[arg(long, default_value_t = 5.0)]
        seconds: f64,
        #[arg(long, default_value_t = false)]
        verbose: bool,
    },
    Selftest {
        #[arg(long)]
        tmpdir: Option<PathBuf>,
        #[arg(long, default_value_t = false)]
        keep: bool,
    },
    Gui {
        #[arg(long)]
        config: Option<PathBuf>,
        #[arg(long, help = "initial tab index (0 Record, 1 Results, 2 Graphs, 3 Custom Graph, 4 Details, 5 Debug, 6 Settings)")]
        tab: Option<usize>,
    },
    Run {
        #[arg(long)]
        log_dir: Option<PathBuf>,
        #[arg(long, default_value_t = 0.03)]
        poll: f64,
        #[arg(long)]
        openvr_dll: Option<PathBuf>,
        #[arg(long, default_value_t = false)]
        no_openvr: bool,
        #[arg(long, default_value_t = 10.0)]
        grace: f64,
        #[arg(long, default_value_t = 10.0)]
        status_every: f64,
        #[arg(long, default_value_t = false)]
        verbose: bool,
        #[arg(long, default_value_t = false)]
        quiet: bool,
        #[arg(long, default_value_t = 8117)]
        overlay_port: u16,
        #[arg(long, default_value_t = false)]
        no_overlay: bool,
    },
    Steamvr {
        #[arg(long, default_value_t = false)]
        install: bool,
        #[arg(long, default_value_t = false)]
        uninstall: bool,
        #[arg(long, default_value_t = false)]
        no_autolaunch: bool,
        #[arg(long)]
        steam_dir: Option<PathBuf>,
    },
    Install {
        #[arg(long)]
        dir: Option<PathBuf>,
        #[arg(long)]
        steam_dir: Option<PathBuf>,
        #[arg(long, default_value_t = false)]
        no_autolaunch: bool,
        #[arg(long, default_value_t = false)]
        no_gui_autostart: bool,
        #[arg(long, default_value_t = false)]
        no_shortcuts: bool,
    },
    Uninstall {
        #[arg(long)]
        steam_dir: Option<PathBuf>,
        #[arg(long, default_value_t = false)]
        purge: bool,
        #[arg(long, short = 'y', default_value_t = false)]
        yes: bool,
        #[arg(long, default_value_t = false)]
        no_stop_runner: bool,
        #[arg(long, default_value_t = false)]
        remove_exe: bool,
    },
}

fn main() {
    let cli = Cli::parse();
    std::process::exit(match cli.cmd {
        None => { gui::run_gui(cli.config, None); 0 }
        Some(Cmd::Record { .. }) => recorder::cmd_record(cli),
        Some(Cmd::Analyze { .. }) => analysis::cmd_analyze(cli),
        Some(Cmd::Probe { .. }) => openvr::cmd_probe(cli),
        Some(Cmd::Selftest { .. }) => selftest::cmd_selftest(cli),
        Some(Cmd::Gui { config, tab }) => { gui::run_gui(config, tab); 0 }
        Some(Cmd::Run { .. }) => recorder::cmd_run(cli),
        Some(Cmd::Steamvr { .. }) => steamvr::cmd_steamvr(cli),
        Some(Cmd::Install { .. }) => steamvr::cmd_install(cli),
        Some(Cmd::Uninstall { .. }) => steamvr::cmd_uninstall(cli),
    });
}
