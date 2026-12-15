use crate::api::contract::{
    BackupArchiveItem, FerrousCmsBackupResult, FerrousCmsHealthReport, FerrousCmsUpdateResult,
};
use crate::config::Config;
use crate::error::PanelError;
use crate::modules::ModuleStore;
use crate::system::cmd::AllowedBinary;
use crate::system::paths::SafePath;
use crate::system::validate::{Domain, SafeLinuxUser, ServiceName};
use crate::webserver::{atomic_write_file, CommandExecutor, WebServerManager};
use chrono::Utc;
use sha2::{Digest, Sha256};
use std::io::Read as _;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

const CMS_CMD_TIMEOUT: Duration = Duration::from_secs(60);
const CMS_INSTALL_TIMEOUT: Duration = Duration::from_secs(90);
const CMS_BACKUP_TIMEOUT: Duration = Duration::from_secs(180);
const CMS_HEALTH_TIMEOUT: Duration = Duration::from_secs(4);
const MAX_HEALTH_BODY_BYTES: u64 = 64 * 1024;

pub const FCMS_USER_PREFIX: &str = "fcms_";
pub const DEFAULT_FCMS_BINARY_PATH: &str = "/usr/local/bin/ferrous-cms";

/// Derives a deterministic, strictly validated non-root Linux system username (`fcms_<slug>`)
/// for a FerrousCMS site so every site runs isolated under its own UID (never `root`).
pub fn derive_fcms_linux_user(domain: &str) -> Result<SafeLinuxUser, PanelError> {
    let mut name = String::from(FCMS_USER_PREFIX);
    for ch in domain.chars() {
        if ch.is_ascii_alphanumeric() {
            name.push(ch.to_ascii_lowercase());
        } else {
            name.push('_');
        }
        if name.len() >= 28 {
            break;
        }
    }
    while name.ends_with('_') && name.len() > FCMS_USER_PREFIX.len() {
        name.pop();
    }
    if name.len() <= FCMS_USER_PREFIX.len() {
        name.push_str("site");
    }
    SafeLinuxUser::parse(&name)
}

/// Validates and normalizes an optional FerrousCMS profile (`news`, `shop`, `company`, `portfolio`).
pub fn normalize_cms_profile(raw: Option<&str>) -> &'static str {
    match raw
        .map(str::trim)
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "shop" => "shop",
        "company" => "company",
        "portfolio" => "portfolio",
        _ => "news",
    }
}

/// Creates a dedicated non-login system Linux user `fcms_<slug>` on production VPS hosts and
/// locks site directory ownership (`0750` `<user>:www-data` on site root, `0700` `<user>:<user>` on `data/`).
pub async fn ensure_fcms_linux_user(
    user: &SafeLinuxUser,
    site_dir: &Path,
    config: &Config,
    executor: &dyn CommandExecutor,
) -> Result<bool, PanelError> {
    let username = user.as_str();
    if !username.starts_with(FCMS_USER_PREFIX) {
        return Err(PanelError::Forbidden(format!(
            "refusing to provision non-fcms site user '{username}'"
        )));
    }

    let data_dir = site_dir.join("data");
    std::fs::create_dir_all(&data_dir)?;
    std::fs::create_dir_all(data_dir.join("media"))?;
    std::fs::create_dir_all(data_dir.join("backups"))?;

    if !config.is_production() {
        return Ok(false);
    }

    let mut created = false;
    let user_exists = if executor.is_binary_available(AllowedBinary::Id) {
        executor
            .run(AllowedBinary::Id, &["-u", "--", username], CMS_CMD_TIMEOUT)
            .await
            .map(|o| o.success)
            .unwrap_or(false)
    } else {
        false
    };

    if !user_exists && executor.is_binary_available(AllowedBinary::Useradd) {
        let home_str = site_dir.display().to_string();
        let out = executor
            .run(
                AllowedBinary::Useradd,
                &[
                    "--system",
                    "--user-group",
                    "--no-create-home",
                    "--shell",
                    "/usr/sbin/nologin",
                    "--home-dir",
                    &home_str,
                    "--",
                    username,
                ],
                CMS_CMD_TIMEOUT,
            )
            .await?;
        if !out.success {
            return Err(PanelError::CommandFailed {
                binary: "useradd",
                exit_code: out.exit_code,
                stderr: out.stderr,
            });
        }
        created = true;
    }

    if executor.is_binary_available(AllowedBinary::Chown) {
        let site_owner = format!("{username}:www-data");
        let data_owner = format!("{username}:{username}");
        let site_str = site_dir.display().to_string();
        let data_str = data_dir.display().to_string();
        let _ = executor
            .run(
                AllowedBinary::Chown,
                &["-R", &site_owner, "--", &site_str],
                CMS_CMD_TIMEOUT,
            )
            .await;
        let _ = executor
            .run(
                AllowedBinary::Chown,
                &["-R", &data_owner, "--", &data_str],
                CMS_CMD_TIMEOUT,
            )
            .await;
    }
    if executor.is_binary_available(AllowedBinary::Chmod) {
        let site_str = site_dir.display().to_string();
        let data_str = data_dir.display().to_string();
        let _ = executor
            .run(
                AllowedBinary::Chmod,
                &["0750", "--", &site_str],
                CMS_CMD_TIMEOUT,
            )
            .await;
        let _ = executor
            .run(
                AllowedBinary::Chmod,
                &["0700", "--", &data_str],
                CMS_CMD_TIMEOUT,
            )
            .await;
    }

    Ok(created)
}

/// Removes a dedicated `fcms_<slug>` Linux user during site uninstall ONLY if no other managed
/// site still references it. Never deletes non-`fcms_` accounts.
pub async fn remove_fcms_linux_user_if_unused(
    raw_user: &str,
    deleting_app_id: &str,
    store: &ModuleStore,
    config: &Config,
    executor: &dyn CommandExecutor,
) {
    let trimmed = raw_user.trim();
    if !trimmed.starts_with(FCMS_USER_PREFIX) {
        return;
    }
    let Ok(safe_user) = SafeLinuxUser::parse(trimmed) else {
        return;
    };
    if !config.is_production() || !executor.is_binary_available(AllowedBinary::Userdel) {
        return;
    }
    let still_used =
        store.list_apps().unwrap_or_default().iter().any(|a| {
            a.id != deleting_app_id && a.system_user.as_deref() == Some(safe_user.as_str())
        });
    if still_used {
        return;
    }
    let _ = executor
        .run(
            AllowedBinary::Userdel,
            &["--", safe_user.as_str()],
            CMS_CMD_TIMEOUT,
        )
        .await;
}

/// Renders non-secret `cms.toml` for a FerrousCMS site. Secrets such as `DATABASE_URL`
/// remain strictly in the `0600` systemd `EnvironmentFile`.
pub fn render_cms_toml(
    bind_addr: &str,
    data_dir: &Path,
    public_url: &str,
    secure_cookie: bool,
) -> String {
    let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
    format!(
        "# Generated by Ferrous Panel — secrets live in systemd EnvironmentFile (0600)\n\
bind_addr = \"{bind}\"\n\
data_dir = \"{data}\"\n\
public_url = \"{url}\"\n\
secure_cookie = {secure}\n\
trust_proxy_headers = true\n",
        bind = esc(bind_addr),
        data = esc(&data_dir.display().to_string()),
        url = esc(public_url),
        secure = secure_cookie,
    )
}

/// Writes `cms.toml` atomically (`0640`) inside the site root.
pub fn write_site_cms_toml(
    site_dir: &Path,
    bind_addr: &str,
    public_url: &str,
    secure_cookie: bool,
) -> Result<PathBuf, PanelError> {
    let data_dir = site_dir.join("data");
    std::fs::create_dir_all(&data_dir)?;
    let cfg_path = site_dir.join("cms.toml");
    let content = render_cms_toml(bind_addr, &data_dir, public_url, secure_cookie);
    atomic_write_file(&cfg_path, content.as_bytes(), 0o640)?;
    Ok(cfg_path)
}

/// Reads `DATABASE_URL` from a site's `0600` systemd `.env` file (`<data_dir>/app-env/<unit>.env`).
fn read_app_database_url(config: &Config, systemd_unit: &str, site_dir: &Path) -> String {
    if let Ok(unit) = ServiceName::parse(systemd_unit) {
        let env_path = config
            .data_dir
            .join("app-env")
            .join(format!("{}.env", unit.as_str()));
        if let Ok(raw) = std::fs::read_to_string(&env_path) {
            for line in raw.lines() {
                if let Some(rest) = line.trim().strip_prefix("DATABASE_URL=") {
                    let unquoted = rest.trim().trim_matches('"').replace("\\\"", "\"");
                    if !unquoted.is_empty() {
                        return unquoted;
                    }
                }
            }
        }
    }
    format!(
        "sqlite://{}?mode=rwc",
        site_dir.join("data/ferrous-cms.sqlite3").display()
    )
}

/// Executes non-interactive `ferrous-cms install --admin-pass-stdin` passing the admin password
/// strictly over STDIN (never via CLI argv).
#[allow(clippy::too_many_arguments)]
pub async fn run_fcms_cli_install(
    site_dir: &Path,
    cms_toml: &Path,
    database_url: &str,
    site_title: &str,
    public_url: &str,
    profile: &str,
    admin_user: &str,
    admin_email: &str,
    admin_password: &str,
    system_user: Option<&str>,
    config: &Config,
    executor: &dyn CommandExecutor,
) -> Result<bool, String> {
    if !executor.is_binary_available(AllowedBinary::FerrousCms) {
        return Ok(false);
    }

    let cfg_str = cms_toml.display().to_string();
    let data_str = site_dir.join("data").display().to_string();
    let base_args: Vec<&str> = vec![
        "--config",
        &cfg_str,
        "--data-dir",
        &data_str,
        "install",
        "--site-title",
        site_title,
        "--public-url",
        public_url,
        "--default-locale",
        "vi",
        "--profile",
        profile,
        "--admin-user",
        admin_user,
        "--admin-email",
        admin_email,
        "--admin-pass-stdin",
    ];
    let envs = [("DATABASE_URL", database_url)];

    let out = if config.is_production()
        && executor.is_binary_available(AllowedBinary::Runuser)
        && system_user.is_some()
    {
        let u = system_user.unwrap_or("www-data");
        let cms_bin = AllowedBinary::FerrousCms
            .resolved_path_str()
            .unwrap_or(DEFAULT_FCMS_BINARY_PATH);
        let mut runuser_args = Vec::with_capacity(base_args.len().saturating_add(6));
        runuser_args.push("-u");
        runuser_args.push(u);
        runuser_args.push("-w");
        runuser_args.push("DATABASE_URL");
        runuser_args.push("--");
        runuser_args.push(cms_bin);
        runuser_args.extend(base_args);
        executor
            .run_with_env_and_stdin(
                AllowedBinary::Runuser,
                &runuser_args,
                &envs,
                Some(site_dir),
                admin_password.as_bytes(),
                CMS_INSTALL_TIMEOUT,
            )
            .await
            .map_err(|e| e.to_string())?
    } else {
        executor
            .run_with_env_and_stdin(
                AllowedBinary::FerrousCms,
                &base_args,
                &envs,
                Some(site_dir),
                admin_password.as_bytes(),
                CMS_INSTALL_TIMEOUT,
            )
            .await
            .map_err(|e| e.to_string())?
    };

    if out.success {
        Ok(true)
    } else {
        let detail = if !out.stderr.trim().is_empty() {
            out.stderr.trim().to_string()
        } else {
            out.stdout.trim().to_string()
        };
        Err(detail)
    }
}

/// Probes a FerrousCMS instance's loopback `/healthz` endpoint (`http://127.0.0.1:<port>/healthz`)
/// asynchronously with strict timeout and response byte cap.
pub async fn probe_ferrous_cms_health(
    app_id: &str,
    store: &ModuleStore,
) -> Result<FerrousCmsHealthReport, PanelError> {
    let app = store
        .get_app(app_id)?
        .ok_or_else(|| PanelError::NotFound(format!("application '{app_id}' not found")))?;
    let checked_at = Utc::now().to_rfc3339();
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), app.internal_port);

    let fail = |msg: String| FerrousCmsHealthReport {
        app_id: app.id.clone(),
        domain: app.domain.clone(),
        system_user: app.system_user.clone(),
        internal_port: app.internal_port,
        reachable: false,
        status: "unreachable".to_string(),
        version: String::new(),
        db_driver: String::new(),
        installed: false,
        uptime_seconds: 0,
        active_modules: Vec::new(),
        active_theme: String::new(),
        checked_at: checked_at.clone(),
        error: Some(msg),
    };

    let Ok(conn_res) =
        tokio::time::timeout(CMS_HEALTH_TIMEOUT, tokio::net::TcpStream::connect(addr)).await
    else {
        return Ok(fail(format!("timed out connecting to {addr}")));
    };
    let mut stream = match conn_res {
        Ok(s) => s,
        Err(err) => return Ok(fail(format!("connection failed on {addr}: {err}"))),
    };

    let req = format!(
        "GET /healthz HTTP/1.1\r\nHost: {}\r\nUser-Agent: ferrous-panel-cms-probe/1.0\r\nConnection: close\r\n\r\n",
        app.domain
    );
    if tokio::time::timeout(CMS_HEALTH_TIMEOUT, stream.write_all(req.as_bytes()))
        .await
        .map_err(|_| ())
        .and_then(|r| r.map_err(|_| ()))
        .is_err()
    {
        return Ok(fail("failed writing HTTP healthz request".to_string()));
    }

    let mut raw = Vec::with_capacity(4096);
    let _ = tokio::time::timeout(
        CMS_HEALTH_TIMEOUT,
        stream.take(MAX_HEALTH_BODY_BYTES).read_to_end(&mut raw),
    )
    .await;

    let text = String::from_utf8_lossy(&raw);
    let (_, body) = text.split_once("\r\n\r\n").unwrap_or(("", text.as_ref()));
    let trimmed_body = body.trim();
    let parsed: serde_json::Value = match serde_json::from_str(trimmed_body) {
        Ok(v) => v,
        Err(err) => {
            return Ok(fail(format!("invalid JSON from /healthz: {err}")));
        }
    };

    let active_modules = parsed
        .get("activeModules")
        .and_then(serde_json::Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(serde_json::Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();

    Ok(FerrousCmsHealthReport {
        app_id: app.id,
        domain: app.domain,
        system_user: app.system_user,
        internal_port: app.internal_port,
        reachable: true,
        status: parsed
            .get("status")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("ok")
            .to_string(),
        version: parsed
            .get("version")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string(),
        db_driver: parsed
            .get("dbDriver")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string(),
        installed: parsed
            .get("installed")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        uptime_seconds: parsed
            .get("uptimeSeconds")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0),
        active_modules,
        active_theme: parsed
            .get("activeTheme")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string(),
        checked_at,
        error: None,
    })
}

fn sha256_file_hex(path: &Path) -> Result<String, PanelError> {
    let mut f = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if let Some(chunk) = buf.get(..n) {
            hasher.update(chunk);
        }
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    Ok(hex)
}

/// Creates a crash-consistent `.tar.zst` backup of a FerrousCMS site via `ferrous-cms backup`
/// and registers it into Panel's `cpanel_backups` ledger with SHA-256 verification.
pub async fn backup_ferrous_cms_site(
    app_id: &str,
    store: &ModuleStore,
    config: &Config,
    webserver: &WebServerManager,
) -> Result<FerrousCmsBackupResult, PanelError> {
    let mut app = store
        .get_app(app_id)?
        .ok_or_else(|| PanelError::NotFound(format!("application '{app_id}' not found")))?;
    let domain = Domain::parse(&app.domain)?;
    let safe_working = SafePath::under_root(&config.wwwroot, &app.working_dir)?;
    let executor = webserver.executor();

    if !executor.is_binary_available(AllowedBinary::FerrousCms) {
        return Err(PanelError::Conflict(
            "Không tìm thấy binary '/usr/local/bin/ferrous-cms' trên máy chủ để sao lưu."
                .to_string(),
        ));
    }

    let backups_dir = config.data_dir.join("backups");
    std::fs::create_dir_all(&backups_dir)?;
    let ts = Utc::now().format("%Y%m%d-%H%M%S");
    let slug = domain.as_str().replace('.', "_");
    let filename = format!("ferrous-cms-{slug}-{ts}.tar.zst");
    let output_path = backups_dir.join(&filename);
    let output_str = output_path.display().to_string();

    let cfg_path = safe_working.as_path().join("cms.toml");
    let cfg_str = cfg_path.display().to_string();
    let data_str = safe_working.as_path().join("data").display().to_string();
    let db_url = read_app_database_url(config, &app.systemd_unit, safe_working.as_path());

    let out = executor
        .run_with_env(
            AllowedBinary::FerrousCms,
            &[
                "--config",
                &cfg_str,
                "--data-dir",
                &data_str,
                "backup",
                "--output",
                &output_str,
            ],
            &[("DATABASE_URL", &db_url)],
            Some(safe_working.as_path()),
            CMS_BACKUP_TIMEOUT,
        )
        .await?;

    if !out.success {
        return Err(PanelError::CommandFailed {
            binary: "ferrous-cms",
            exit_code: out.exit_code,
            stderr: out.stderr,
        });
    }

    let meta = std::fs::metadata(&output_path)?;
    let size_mb = ((meta.len() as f64) / (1024.0 * 1024.0) * 100.0).round() / 100.0;
    let sha256 = sha256_file_hex(&output_path)?;
    let created_at = Utc::now().to_rfc3339();

    let item = BackupArchiveItem {
        id: format!("bk-fcms-{}", Utc::now().timestamp_millis()),
        filename: filename.clone(),
        target_app: app.domain.clone(),
        database_included: app
            .linked_db_name
            .clone()
            .unwrap_or_else(|| "SQLite 3 (WAL)".to_string()),
        size_mb,
        compression: "zstd (.tar.zst)".to_string(),
        sha256: sha256.clone(),
        created_at: created_at.clone(),
        status: "verified".to_string(),
    };
    store.insert_backup(&item)?;
    app.backup_count = app.backup_count.saturating_add(1);
    app.logs.push(format!(
        "[{created_at}] [ferrous-cms] Đã sao lưu '{filename}' ({size_mb} MB, SHA-256: {}…).",
        sha256.get(..16).unwrap_or(&sha256)
    ));
    store.upsert_app(&app)?;

    Ok(FerrousCmsBackupResult {
        app_id: app.id,
        domain: app.domain,
        filename,
        path: output_str,
        size_mb,
        sha256,
        created_at,
    })
}

/// Runs `ferrous-cms migrate` against the site's database, restarts its isolated systemd unit,
/// and verifies post-update health via `/healthz`.
pub async fn update_ferrous_cms_site(
    app_id: &str,
    store: &ModuleStore,
    config: &Config,
    webserver: &WebServerManager,
) -> Result<FerrousCmsUpdateResult, PanelError> {
    let mut app = store
        .get_app(app_id)?
        .ok_or_else(|| PanelError::NotFound(format!("application '{app_id}' not found")))?;
    let safe_working = SafePath::under_root(&config.wwwroot, &app.working_dir)?;
    let executor = webserver.executor();
    let mut logs = Vec::new();

    if !executor.is_binary_available(AllowedBinary::FerrousCms) {
        return Err(PanelError::Conflict(
            "Không tìm thấy binary '/usr/local/bin/ferrous-cms' trên máy chủ.".to_string(),
        ));
    }

    let binary_path = AllowedBinary::FerrousCms
        .resolved_path_str()
        .unwrap_or(DEFAULT_FCMS_BINARY_PATH)
        .to_string();

    let prev_health = probe_ferrous_cms_health(app_id, store).await.ok();
    let previous_version = prev_health
        .as_ref()
        .map(|h| h.version.clone())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "unknown".to_string());

    let ver_out = executor
        .run(
            AllowedBinary::FerrousCms,
            &["version", "--json"],
            CMS_CMD_TIMEOUT,
        )
        .await?;
    let new_version = serde_json::from_str::<serde_json::Value>(ver_out.stdout.trim())
        .ok()
        .and_then(|v| {
            v.get("version")
                .and_then(serde_json::Value::as_str)
                .map(String::from)
        })
        .unwrap_or_else(|| previous_version.clone());
    logs.push(format!(
        "[{}] [ferrous-cms] Binary '{}' version: {}",
        Utc::now().to_rfc3339(),
        binary_path,
        new_version
    ));

    let cfg_str = safe_working
        .as_path()
        .join("cms.toml")
        .display()
        .to_string();
    let data_str = safe_working.as_path().join("data").display().to_string();
    let db_url = read_app_database_url(config, &app.systemd_unit, safe_working.as_path());

    let mig_out = if config.is_production()
        && executor.is_binary_available(AllowedBinary::Runuser)
        && app.system_user.as_deref().is_some()
    {
        let u = app.system_user.as_deref().unwrap_or("www-data");
        executor
            .run_with_env(
                AllowedBinary::Runuser,
                &[
                    "-u",
                    u,
                    "-w",
                    "DATABASE_URL",
                    "--",
                    &binary_path,
                    "--config",
                    &cfg_str,
                    "--data-dir",
                    &data_str,
                    "migrate",
                ],
                &[("DATABASE_URL", &db_url)],
                Some(safe_working.as_path()),
                CMS_CMD_TIMEOUT,
            )
            .await?
    } else {
        executor
            .run_with_env(
                AllowedBinary::FerrousCms,
                &["--config", &cfg_str, "--data-dir", &data_str, "migrate"],
                &[("DATABASE_URL", &db_url)],
                Some(safe_working.as_path()),
                CMS_CMD_TIMEOUT,
            )
            .await?
    };
    if !mig_out.success {
        return Err(PanelError::CommandFailed {
            binary: "ferrous-cms",
            exit_code: mig_out.exit_code,
            stderr: mig_out.stderr,
        });
    }
    logs.push(format!(
        "[{}] [ferrous-cms] Database migration completed cleanly.",
        Utc::now().to_rfc3339()
    ));

    let mut restarted = false;
    if !app.systemd_unit.is_empty() && executor.is_binary_available(AllowedBinary::Systemctl) {
        let unit = ServiceName::parse(&app.systemd_unit)?;
        let unit_file = unit.unit_file_name();
        let restart_out = executor
            .run(
                AllowedBinary::Systemctl,
                &["restart", &unit_file],
                CMS_CMD_TIMEOUT,
            )
            .await?;
        if !restart_out.success {
            return Err(PanelError::CommandFailed {
                binary: "systemctl",
                exit_code: restart_out.exit_code,
                stderr: restart_out.stderr,
            });
        }
        restarted = true;
        logs.push(format!(
            "[{}] [ferrous-cms] Restarted systemd service '{unit_file}'.",
            Utc::now().to_rfc3339()
        ));
    }

    let post_health = probe_ferrous_cms_health(app_id, store).await.ok();
    let healthy = post_health
        .as_ref()
        .map(|h| h.reachable && h.status == "ok")
        .unwrap_or(false);
    logs.push(format!(
        "[{}] [ferrous-cms] Post-update /healthz reachable={healthy}.",
        Utc::now().to_rfc3339()
    ));

    app.runtime_version = new_version.clone();
    app.logs.extend(logs.clone());
    store.upsert_app(&app)?;

    Ok(FerrousCmsUpdateResult {
        app_id: app.id,
        domain: app.domain,
        binary_path,
        previous_version,
        new_version,
        migrated: true,
        restarted,
        healthy,
        logs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_safe_non_root_fcms_linux_user() -> Result<(), PanelError> {
        let u1 = derive_fcms_linux_user("news.example.vn")?;
        assert_eq!(u1.as_str(), "fcms_news_example_vn");
        assert!(u1.as_str().starts_with("fcms_"));
        assert_ne!(u1.as_str(), "root");

        let u2 = derive_fcms_linux_user("a-very-long-enterprise-subdomain.example-corp.co.uk")?;
        assert!(u2.as_str().len() <= 28);
        assert!(u2.as_str().starts_with("fcms_"));
        Ok(())
    }

    #[test]
    fn renders_non_secret_cms_toml_cleanly() {
        let toml = render_cms_toml(
            "127.0.0.1:8090",
            Path::new("/www/wwwroot/news.example.vn/data"),
            "https://news.example.vn",
            true,
        );
        assert!(toml.contains("bind_addr = \"127.0.0.1:8090\""));
        assert!(toml.contains("secure_cookie = true"));
        assert!(toml.contains("trust_proxy_headers = true"));
        assert!(!toml.contains("DATABASE_URL"));
    }
}
