//! Entry point for `SystemOptimizerService.exe`.
//!
//! Supported invocation modes:
//! - `--service` (or no args when launched by Windows SCM): runs as a Windows Service.
//! - `install [--account local-system|local-service] [--manual]`: installs into Windows SCM.
//! - `uninstall`: stops and deletes the Windows Service from SCM.
//! - `start` / `stop` / `status`: controls or inspects the Windows Service.
//! - `run-console`: runs the exact headless service runtime + Named Pipe server in foreground console.

mod runtime;
mod scm;
mod service_main;

use optimizer_common::{init_logging, AppConfig, AppPaths};
use tokio::sync::watch;

use crate::runtime::ServiceRuntime;
use crate::scm::ServiceAccountMode;

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("--service");

    match cmd {
        "--service" => {
            if let Err(err) = service_main::run_windows_service() {
                eprintln!(
                    "Failed starting Windows Service dispatcher ({err}). \
                     Use 'SystemOptimizerService.exe run-console' to run interactively, \
                     or 'SystemOptimizerService.exe --help' for CLI usage."
                );
                std::process::exit(1);
            }
        }
        "install" => {
            let mut account = ServiceAccountMode::LocalSystem;
            let mut auto_start = true;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--account" if i + 1 < args.len() => {
                        account = ServiceAccountMode::parse(&args[i + 1]);
                        i += 2;
                    }
                    "--manual" => {
                        auto_start = false;
                        i += 1;
                    }
                    _ => i += 1,
                }
            }
            scm::install_service(None, account, auto_start)?;
            println!(
                "Installed Windows service '{}' (account={:?}, auto_start={}).",
                scm::SERVICE_NAME,
                account,
                auto_start
            );
        }
        "uninstall" => {
            scm::uninstall_service()?;
            println!("Uninstalled Windows service '{}'.", scm::SERVICE_NAME);
        }
        "start" => {
            scm::start_service()?;
            println!("Started Windows service '{}'.", scm::SERVICE_NAME);
        }
        "stop" => {
            scm::stop_service()?;
            println!("Stopped Windows service '{}'.", scm::SERVICE_NAME);
        }
        "status" => {
            let st = scm::query_service_status();
            println!(
                "Service '{}': installed={}, running={}, state={}",
                scm::SERVICE_NAME,
                st.installed,
                st.running,
                st.state_label
            );
        }
        "run-console" => {
            let paths = AppPaths::for_desktop();
            paths.ensure_dirs()?;
            let cfg = AppConfig::load_from_file(&paths.config_file).unwrap_or_default();
            let _log_guard = init_logging("service-console", &paths.log_dir, &cfg.log_level)?;
            optimizer_common::install_panic_hook("service-console");

            println!(
                "Running Rust System Optimizer Service in console mode (data: {}). Press Ctrl+C to exit.",
                paths.root_dir.display()
            );

            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?;

            rt.block_on(async move {
                let (tx, rx) = watch::channel(false);
                let service_rt = ServiceRuntime::initialize(paths, None)?;
                let ctrlc_tx = tx.clone();
                tokio::spawn(async move {
                    if tokio::signal::ctrl_c().await.is_ok() {
                        tracing::info!("Ctrl+C received; stopping console service runtime");
                        let _ = ctrlc_tx.send(true);
                    }
                });
                service_rt.run_until_shutdown(rx).await?;
                Ok::<(), anyhow::Error>(())
            })?;
        }
        "--help" | "-h" | "help" => {
            print_usage();
        }
        other => {
            eprintln!("Unknown command: '{other}'");
            print_usage();
            std::process::exit(2);
        }
    }

    Ok(())
}

fn print_usage() {
    println!(
        "Rust System Optimizer Background Service ({})\n\
         Usage:\n  \
         SystemOptimizerService.exe install [--account local-system|local-service] [--manual]\n  \
         SystemOptimizerService.exe uninstall\n  \
         SystemOptimizerService.exe start\n  \
         SystemOptimizerService.exe stop\n  \
         SystemOptimizerService.exe status\n  \
         SystemOptimizerService.exe run-console\n  \
         SystemOptimizerService.exe --service   (launched automatically by Windows SCM)",
        env!("CARGO_PKG_VERSION")
    );
}
