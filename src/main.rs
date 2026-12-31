mod auth;
mod config;
mod configure;
mod daemon;
mod dhcp;
mod dhcp_socket;
mod guard;
mod inventory;
mod openapi;
mod proxmox;
mod routes;
mod service_install;
mod vnc_assets;

use std::env;
use std::path::Path;

use config::AppConfig;
use daemon::Daemon;
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;

fn init_logging(default_level: &str) {
    let normalized_level = normalize_log_level(default_level);
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new(normalized_level));

    tracing_subscriber::fmt().with_env_filter(filter).init();
}

fn normalize_log_level(value: &str) -> String {
    if value.eq_ignore_ascii_case("info-yapless") {
        return "info".to_owned();
    }

    value.to_owned()
}

fn validate_config(cfg: &AppConfig) -> Result<(), String> {
    if cfg.api.bind == "string"
        || cfg.proxmox.pvesh_bin == "string"
        || cfg.proxmox.pct_bin == "string"
        || cfg.dhcp.bind == "string"
        || cfg.dhcp.server_ip == "string"
        || cfg.dhcp.database_path == "string"
    {
        return Err("configuration contains placeholder 'string' values; update feathertail.toml with real paths/addresses".to_owned());
    }

    if cfg.daemon.poll_interval_secs == 0 {
        return Err("daemon.poll_interval_secs must be > 0".to_owned());
    }

    Ok(())
}

/// `feathertail set-password [--config path]`: reads the new password from
/// FEATHERTAIL_ADMIN_PASSWORD or from stdin (first line), stores a bcrypt hash in the config.
fn run_set_password(config_path: &str) -> Result<(), String> {
    let password = match env::var("FEATHERTAIL_ADMIN_PASSWORD") {
        Ok(v) if !v.is_empty() => v,
        _ => {
            eprint!("New admin UI password: ");
            let mut line = String::new();
            std::io::stdin()
                .read_line(&mut line)
                .map_err(|e| e.to_string())?;
            line.trim_end_matches(['\r', '\n']).to_owned()
        }
    };
    if !Path::new(config_path).exists() {
        AppConfig::load_or_bootstrap(Path::new(config_path)).map_err(|e| e.to_string())?;
    }
    let hash = auth::hash_password(&password)?;
    auth::write_password_hash(config_path, &hash)
}

/// Production start-up checks: systemd unit refresh, Proxmox host check, noVNC assets.
fn start_checks(config_path: &str) {
    if let Err(err) = service_install::refresh_managed_service_on_start(config_path) {
        error!(error = %err, "failed to refresh managed systemd unit");
    }

    if !vnc_assets::is_proxmox_host() {
        error!("FeatherTail agent only runs on proxmox hosts");
        eprintln!("FeatherTail agent only runs on proxmox hosts");
        std::process::exit(1);
    }

    if let Err(err) = vnc_assets::install_bundled_vnc_assets() {
        error!(error = %err, "failed to install bundled noVNC assets");
        eprintln!("failed to install bundled noVNC assets: {err}");
        std::process::exit(1);
    }

    info!(target = "/usr/share/novnc-pve", "bundled noVNC assets installed");
}

fn print_usage() {
    println!("Usage: feathertail [command] [--config <path>] [--once] [--dev]");
    println!();
    println!("Commands:");
    println!("  (none)           run the daemon");
    println!("  configure        interactive setup (FeatherPanel and/or simple DHCP)");
    println!("  set-password     set the admin web UI password");
    println!("  service-install  install the binary as a systemd service");
    println!("  help             show this help");
    println!();
    println!("Default config: /etc/feathertail/feathertail.toml");
}

#[tokio::main]
async fn main() {
    let local_default = "feathertail.toml";
    let system_default = "/etc/feathertail/feathertail.toml";
    let mut config_path = if Path::new(local_default).exists() {
        local_default.to_owned()
    } else {
        system_default.to_owned()
    };
    let mut run_once = false;
    let mut dev_mode = false;
    let mut service_install_mode = false;
    let mut set_password_mode = false;
    let mut configure_mode = false;

    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "service-install" => service_install_mode = true,
            "set-password" => set_password_mode = true,
            "configure" | "setup" => configure_mode = true,
            "help" | "--help" | "-h" => {
                print_usage();
                return;
            }
            "--once" => run_once = true,
            "--dev" => dev_mode = true,
            "--config" => {
                if let Some(path) = args.next() {
                    config_path = path;
                } else {
                    eprintln!("missing value for --config");
                    std::process::exit(2);
                }
            }
            // A bare argument is a config path only if it looks like one; anything else is a
            // mistyped command and must not create a stray config file.
            value if value.ends_with(".toml") || value.contains('/') || Path::new(value).is_file() => {
                config_path = value.to_owned();
            }
            other => {
                eprintln!("unknown command '{other}'");
                eprintln!();
                print_usage();
                std::process::exit(2);
            }
        }
    }

    if configure_mode {
        match configure::run(&config_path) {
            Ok(()) => return,
            Err(err) => {
                eprintln!("configure failed: {err}");
                std::process::exit(1);
            }
        }
    }

    if set_password_mode {
        match run_set_password(&config_path) {
            Ok(()) => {
                println!("Admin UI password saved to {config_path}. Restart: systemctl restart feathertail");
                return;
            }
            Err(err) => {
                eprintln!("set-password failed: {err}");
                std::process::exit(1);
            }
        }
    }

    if service_install_mode {
        match service_install::install_service(&config_path) {
            Ok(()) => {
                println!("FeatherTail installed and service started");
                return;
            }
            Err(err) => {
                eprintln!("service-install failed: {err}");
                std::process::exit(1);
            }
        }
    }

    let config = match AppConfig::load_or_bootstrap(Path::new(&config_path)) {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("failed to load config from {}: {err}", config_path);
            std::process::exit(1);
        }
    };

    if let Err(err) = validate_config(&config) {
        eprintln!("invalid config {}: {err}", config_path);
        std::process::exit(1);
    }

    init_logging(&config.daemon.log_level);

    if config.auth.api_token.trim().is_empty() || config.auth.api_token.trim() == "change-me" {
        warn!(
            config = %config_path,
            "auth.api_token is still the default 'change-me' — set a strong token (FeatherPanel setup command / FP_TAIL_TOKEN) before exposing the API"
        );
        eprintln!(
            "WARNING: FeatherTail auth.api_token is still 'change-me'. Configure a panel-issued token before exposing port {}.",
            config.api.bind
        );
    }

    if dev_mode {
        // Local development (e.g. Windows/macOS): no Proxmox checks, no systemd, no noVNC.
        // Guests are read from FEATHERTAIL_PVE_NODES_DIR (see dev/pve) instead of /etc/pve.
        warn!("DEV MODE: skipping proxmox host checks, systemd refresh and noVNC install");
        eprintln!("FeatherTail DEV MODE: not for production use");
    } else {
        start_checks(&config_path);
    }

    info!(
        name = %config.daemon.name,
        bind = %config.api.bind,
        pvesh = %config.proxmox.pvesh_bin,
        pct = %config.proxmox.pct_bin,
        "starting proxmox daemon"
    );

    let mut daemon = match Daemon::new(config, config_path.clone()).await {
        Ok(d) => d,
        Err(err) => {
            error!(error = %err, "failed to initialize daemon");
            std::process::exit(1);
        }
    };

    let result = if run_once {
        daemon.run_once().await
    } else {
        daemon.run(dev_mode).await
    };

    if let Err(err) = result {
        error!(error = %err, "daemon exited with an error");
        std::process::exit(1);
    }

    info!("daemon stopped cleanly");
}
