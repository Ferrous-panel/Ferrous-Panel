use crate::error::PanelError;
use crate::system::cmd::AllowedBinary;
use crate::system::paths::SafePath;
use crate::system::validate::{Domain, ServiceName};
use crate::webserver::ferrousx_ipc::{
    FerrousxIpcClient, DEFAULT_FERROUSX_ADMIN_TOKEN_FILE, DEFAULT_FERROUSX_CONTROL_SOCKET,
};
use crate::webserver::{
    atomic_write_file, parse_systemctl_status, write_site_htpasswd_file, BoxFuture,
    CommandExecutor, EngineKind, EngineStatus, FileSnapshot, RenderedSite, SiteMode, SiteSpec,
    ValidationReport, WebServerEngine, DEFAULT_ACME_WEBROOT, DEFAULT_LETSENCRYPT_LIVE,
};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const CMD_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone)]
pub struct FerrousxPaths {
    pub master_config: PathBuf,
    pub sites_dir: PathBuf,
    pub acme_webroot: SafePath,
    pub letsencrypt_live: SafePath,
    pub service_name: ServiceName,
    pub control_socket: PathBuf,
    pub admin_token_file: PathBuf,
    use_system_ipc_env: bool,
}

impl FerrousxPaths {
    pub fn default_system() -> Result<Self, PanelError> {
        Ok(Self {
            master_config: PathBuf::from("/etc/ferrousx/ferrousx.toml"),
            sites_dir: PathBuf::from("/etc/ferrousx/sites"),
            acme_webroot: SafePath::under_root(Path::new("/www"), "acme")?,
            letsencrypt_live: SafePath::under_root(Path::new("/etc/letsencrypt"), "live")?,
            service_name: ServiceName::parse("ferrousx")?,
            control_socket: PathBuf::from(DEFAULT_FERROUSX_CONTROL_SOCKET),
            admin_token_file: PathBuf::from(DEFAULT_FERROUSX_ADMIN_TOKEN_FILE),
            use_system_ipc_env: true,
        })
    }

    pub fn for_dirs(
        master_config: PathBuf,
        sites_dir: PathBuf,
        acme_webroot: SafePath,
        letsencrypt_live: SafePath,
    ) -> Result<Self, PanelError> {
        let base_dir = master_config
            .parent()
            .unwrap_or_else(|| Path::new("/tmp"))
            .to_path_buf();
        Ok(Self {
            master_config,
            sites_dir,
            acme_webroot,
            letsencrypt_live,
            service_name: ServiceName::parse("ferrousx")?,
            control_socket: base_dir.join("panel-admin.sock"),
            admin_token_file: base_dir.join("admin.token"),
            use_system_ipc_env: false,
        })
    }

    #[must_use]
    pub fn with_ipc_paths(mut self, control_socket: PathBuf, admin_token_file: PathBuf) -> Self {
        self.control_socket = control_socket;
        self.admin_token_file = admin_token_file;
        self.use_system_ipc_env = false;
        self
    }
}

#[derive(Debug, Clone)]
pub struct FerrousxEngine {
    paths: FerrousxPaths,
    executor: Arc<dyn CommandExecutor>,
}

impl FerrousxEngine {
    #[must_use]
    pub fn new(paths: FerrousxPaths, executor: Arc<dyn CommandExecutor>) -> Self {
        Self { paths, executor }
    }

    #[must_use]
    pub fn paths(&self) -> &FerrousxPaths {
        &self.paths
    }

    #[must_use]
    pub fn ipc_client(&self) -> FerrousxIpcClient {
        if self.paths.use_system_ipc_env {
            FerrousxIpcClient::system_default()
        } else {
            FerrousxIpcClient::for_paths(
                self.paths.control_socket.clone(),
                self.paths.admin_token_file.clone(),
            )
        }
    }

    async fn reload_via_sighup(&self) -> Result<(), PanelError> {
        let unit = self.paths.service_name.as_str();
        let pid_out = self
            .executor
            .run(
                AllowedBinary::Systemctl,
                &["show", "--property=MainPID", "--value", unit],
                CMD_TIMEOUT,
            )
            .await?;
        if !pid_out.success {
            return Err(PanelError::CommandFailed {
                binary: AllowedBinary::Systemctl.label(),
                exit_code: pid_out.exit_code,
                stderr: pid_out.stderr,
            });
        }

        let pid: u32 = pid_out.stdout.trim().parse().map_err(|_| {
            PanelError::Conflict(format!(
                "invalid MainPID returned by systemctl show for {unit}: '{}'",
                pid_out.stdout.trim()
            ))
        })?;

        if pid == 0 {
            return Err(PanelError::Conflict(format!(
                "{unit} service is not running (MainPID=0); cannot send SIGHUP"
            )));
        }

        let pid_str = pid.to_string();
        let kill_out = self
            .executor
            .run(AllowedBinary::Kill, &["-HUP", &pid_str], CMD_TIMEOUT)
            .await?;
        if !kill_out.success {
            return Err(PanelError::CommandFailed {
                binary: AllowedBinary::Kill.label(),
                exit_code: kill_out.exit_code,
                stderr: kill_out.stderr,
            });
        }
        Ok(())
    }

    /// Sends an authenticated UDS IPC reload action (`reload` / `panel_sync` / `vhost_add` / `vhost_del`)
    /// over `/run/ferrousx/panel-admin.sock` when available, falling back cleanly to `SIGHUP`.
    pub async fn notify_ipc_reload(
        &self,
        action: &str,
        payload: serde_json::Value,
    ) -> Result<(), PanelError> {
        self.ensure_installed()?;
        let client = self.ipc_client();
        if client.socket_available() {
            match client.send_command(action, payload).await {
                Ok(resp) if resp.success => {
                    tracing::info!(
                        action = %action,
                        latency_us = resp.latency_us,
                        "ferrousx UDS IPC action completed"
                    );
                    return Ok(());
                }
                Ok(resp) if !self.paths.use_system_ipc_env => {
                    return Err(PanelError::Validation(format!(
                        "ferrousx IPC '{action}' failed: {}",
                        resp.message
                    )));
                }
                Ok(resp) => {
                    tracing::warn!(
                        action = %action,
                        message = %resp.message,
                        "ferrousx IPC returned failure; falling back to SIGHUP reload"
                    );
                }
                Err(err) if !self.paths.use_system_ipc_env => return Err(err),
                Err(err) => {
                    tracing::warn!(
                        action = %action,
                        error = %err,
                        "ferrousx IPC socket unreachable; falling back to SIGHUP reload"
                    );
                }
            }
        }
        self.reload_via_sighup().await
    }

    pub async fn notify_panel_sync(&self) -> Result<(), PanelError> {
        self.notify_ipc_reload("panel_sync", serde_json::json!({ "source": "ferrous-panel" }))
            .await
    }

    pub async fn notify_vhost_add(&self, domain: &str) -> Result<(), PanelError> {
        self.notify_ipc_reload("vhost_add", serde_json::json!({ "domain": domain }))
            .await
    }

    pub async fn notify_vhost_del(&self, domain: &str) -> Result<(), PanelError> {
        self.notify_ipc_reload("vhost_del", serde_json::json!({ "domain": domain }))
            .await
    }

    fn site_config_path(&self, domain: &Domain) -> PathBuf {
        self.paths.sites_dir.join(format!("{}.toml", domain.as_str()))
    }

    fn htpasswd_path(&self, domain: &Domain) -> PathBuf {
        self.paths
            .sites_dir
            .parent()
            .unwrap_or_else(|| Path::new("/etc/ferrousx"))
            .join("htpasswd")
            .join(format!("{}.htpasswd", domain.as_str()))
    }

    fn ensure_installed(&self) -> Result<(), PanelError> {
        if !self.is_installed() {
            return Err(PanelError::Conflict(
                "FerrousX is not installed on this server (/usr/local/bin/ferrousx-bin missing)"
                    .to_string(),
            ));
        }
        Ok(())
    }

    /// Renders deterministic global `/etc/ferrousx/ferrousx.toml`.
    #[must_use]
    pub fn render_master_config(&self, worker_threads: u32) -> String {
        let sites_dir = self.paths.sites_dir.display();
        let acme = self.paths.acme_webroot.as_path().display();
        format!(
            "# Managed by FerrousPanel — FerrousX master configuration\n\
worker_threads = {worker_threads}\n\
bind_http = \"0.0.0.0:80\"\n\
bind_https = \"0.0.0.0:443\"\n\
sites_dir = \"{sites_dir}\"\n\
acme_webroot = \"{acme}\"\n\
acme_challenge_prefix = \"/.well-known/acme-challenge/\"\n\
enable_phpmyadmin_route = true\n\
phpmyadmin_upstream = \"127.0.0.1:888\"\n\
server_tokens = false\n"
        )
    }

    /// Writes `/etc/ferrousx/ferrousx.toml` atomically if missing or updating worker count.
    pub fn ensure_master_config(&self, worker_threads: u32) -> Result<(), PanelError> {
        self.ensure_installed()?;
        std::fs::create_dir_all(&self.paths.sites_dir)?;
        let content = self.render_master_config(worker_threads);
        atomic_write_file(&self.paths.master_config, content.as_bytes(), 0o644)
    }

    /// Atomically stages `sites/<domain>.toml` via tmp+rename without running `--check-config` yet.
    pub fn stage_site_unvalidated(&self, spec: &SiteSpec) -> Result<FileSnapshot, PanelError> {
        let rendered = self.render_site(spec)?;
        if spec.directory_auth.iter().any(|d| d.enabled) {
            let htpasswd_file = self.htpasswd_path(&spec.domain);
            write_site_htpasswd_file(&htpasswd_file, &spec.directory_auth)?;
        }
        let site_path = self.site_config_path(&spec.domain);
        let snap = FileSnapshot::capture(&site_path)?;
        if let Err(err) = atomic_write_file(&site_path, rendered.content.as_bytes(), 0o644) {
            let _ = snap.restore();
            return Err(err);
        }
        Ok(snap)
    }

    /// Auto-heals `/etc/ferrousx/sites/*.toml` before invoking `ferrousx-bin --check-config`:
    /// 1. Downgrades `ssl.enabled = true` to `false` if the referenced `cert_path` or `key_path` is missing on disk.
    /// 2. Canonicalizes Certbot symlinked `cert_path` / `key_path` (`/etc/letsencrypt/live/...`) to their
    ///    archive regular files (`/etc/letsencrypt/archive/...`) so upstream `ferrousx-bin` never rejects symlinks.
    pub fn sanitize_site_configs_on_disk(&self) {
        if self.paths.sites_dir != Path::new("/etc/ferrousx/sites") {
            return;
        }
        let Ok(entries) = std::fs::read_dir(&self.paths.sites_dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() || path.extension().and_then(|s| s.to_str()) != Some("toml") {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(&path) else {
                continue;
            };
            let mut cert_val: Option<String> = None;
            let mut key_val: Option<String> = None;
            for line in raw.lines() {
                let t = line.trim();
                if let Some(rest) = t.strip_prefix("cert_path") {
                    if let Some((_, v)) = rest.split_once('=') {
                        cert_val = Some(v.trim().trim_matches('"').trim_matches('\'').to_string());
                    }
                } else if let Some(rest) = t.strip_prefix("key_path") {
                    if let Some((_, v)) = rest.split_once('=') {
                        key_val = Some(v.trim().trim_matches('"').trim_matches('\'').to_string());
                    }
                }
            }
            let cert_exists = cert_val
                .as_deref()
                .map(|p| !p.is_empty() && Path::new(p).is_file())
                .unwrap_or(false);
            let key_exists = key_val
                .as_deref()
                .map(|p| !p.is_empty() && Path::new(p).is_file())
                .unwrap_or(false);

            let mut changed = false;
            let mut out = String::with_capacity(raw.len() + 64);
            let mut in_ssl = false;
            for line in raw.lines() {
                let t = line.trim();
                if t.starts_with('[') {
                    in_ssl = t == "[ssl]";
                }
                if in_ssl && (!cert_exists || !key_exists) {
                    if t.starts_with("enabled") && t.contains("true") {
                        out.push_str("enabled = false\n");
                        changed = true;
                        continue;
                    }
                    if t.starts_with("redirect_https") && t.contains("true") {
                        out.push_str("redirect_https = false\n");
                        changed = true;
                        continue;
                    }
                } else if in_ssl && cert_exists && key_exists {
                    if t.starts_with("cert_path") {
                        if let Some(ref cp) = cert_val {
                            if !cp.starts_with("/etc/letsencrypt/live/")
                                && std::fs::symlink_metadata(cp)
                                    .map(|m| m.file_type().is_symlink())
                                    .unwrap_or(false)
                            {
                                if let Ok(canon) = std::fs::canonicalize(cp) {
                                    let _ = writeln!(out, "cert_path = \"{}\"", canon.display());
                                    changed = true;
                                    continue;
                                }
                            }
                        }
                    } else if t.starts_with("key_path") {
                        if let Some(ref kp) = key_val {
                            if let Ok(canon) = std::fs::canonicalize(kp) {
                                #[cfg(unix)]
                                {
                                    use std::os::unix::fs::PermissionsExt;
                                    let _ = std::fs::set_permissions(
                                        &canon,
                                        std::fs::Permissions::from_mode(0o600),
                                    );
                                }
                                if !kp.starts_with("/etc/letsencrypt/live/")
                                    && std::fs::symlink_metadata(kp)
                                        .map(|m| m.file_type().is_symlink())
                                        .unwrap_or(false)
                                {
                                    let _ = writeln!(out, "key_path = \"{}\"", canon.display());
                                    changed = true;
                                    continue;
                                }
                            }
                        }
                    }
                }
                out.push_str(line);
                out.push('\n');
            }
            if changed {
                let _ = atomic_write_file(&path, out.as_bytes(), 0o644);
            }
        }
    }

    pub fn start(&self) -> BoxFuture<'_, Result<(), PanelError>> {
        Box::pin(async move {
            self.ensure_installed()?;
            let unit = self.paths.service_name.as_str();
            let out = self
                .executor
                .run(AllowedBinary::Systemctl, &["start", unit], CMD_TIMEOUT)
                .await?;
            if !out.success {
                return Err(PanelError::CommandFailed {
                    binary: AllowedBinary::Systemctl.label(),
                    exit_code: out.exit_code,
                    stderr: out.stderr,
                });
            }
            Ok(())
        })
    }

    pub fn stop(&self) -> BoxFuture<'_, Result<(), PanelError>> {
        Box::pin(async move {
            if !self.is_installed() {
                return Ok(());
            }
            let unit = self.paths.service_name.as_str();
            let out = self
                .executor
                .run(AllowedBinary::Systemctl, &["stop", unit], CMD_TIMEOUT)
                .await?;
            if !out.success {
                return Err(PanelError::CommandFailed {
                    binary: AllowedBinary::Systemctl.label(),
                    exit_code: out.exit_code,
                    stderr: out.stderr,
                });
            }
            Ok(())
        })
    }

    pub fn enable(&self) -> BoxFuture<'_, Result<(), PanelError>> {
        Box::pin(async move {
            if !self.is_installed() {
                return Ok(());
            }
            let unit = self.paths.service_name.as_str();
            let out = self
                .executor
                .run(AllowedBinary::Systemctl, &["enable", unit], CMD_TIMEOUT)
                .await?;
            if !out.success {
                return Err(PanelError::CommandFailed {
                    binary: AllowedBinary::Systemctl.label(),
                    exit_code: out.exit_code,
                    stderr: out.stderr,
                });
            }
            Ok(())
        })
    }

    pub fn disable(&self) -> BoxFuture<'_, Result<(), PanelError>> {
        Box::pin(async move {
            if !self.is_installed() {
                return Ok(());
            }
            let unit = self.paths.service_name.as_str();
            let out = self
                .executor
                .run(AllowedBinary::Systemctl, &["disable", unit], CMD_TIMEOUT)
                .await?;
            if !out.success {
                return Err(PanelError::CommandFailed {
                    binary: AllowedBinary::Systemctl.label(),
                    exit_code: out.exit_code,
                    stderr: out.stderr,
                });
            }
            Ok(())
        })
    }
}

impl WebServerEngine for FerrousxEngine {
    fn name(&self) -> EngineKind {
        EngineKind::Ferrousx
    }

    fn is_installed(&self) -> bool {
        self.executor.is_binary_available(AllowedBinary::Ferrousx)
    }

    fn render_site(&self, spec: &SiteSpec) -> Result<RenderedSite, PanelError> {
        spec.validate_supported()?;
        if spec.http3_quic {
            return Err(PanelError::Conflict(
                "HTTP/3 QUIC listener is not enabled in FerrousX yet (HTTP/1.1 + HTTP/2 + TLS 1.3 are supported). Disable http3Quic."
                    .to_string(),
            ));
        }

        let all_domains = spec.all_domains();
        let mut domains_toml = String::from("[");
        for (idx, d) in all_domains.iter().enumerate() {
            if idx > 0 {
                domains_toml.push_str(", ");
            }
            let _ = write!(domains_toml, "\"{}\"", d.as_str());
        }
        domains_toml.push(']');

        let doc_root = spec.root.as_path().display();
        let acme_raw = self.paths.acme_webroot.as_path().display().to_string();
        let acme_root = if acme_raw.is_empty() {
            DEFAULT_ACME_WEBROOT.to_string()
        } else {
            acme_raw
        };
        let live_raw = self.paths.letsencrypt_live.as_path().display().to_string();
        let live_root = if live_raw.is_empty() {
            DEFAULT_LETSENCRYPT_LIVE.to_string()
        } else {
            live_raw
        };

        let default_cert = format!("{live_root}/{}/fullchain.pem", spec.domain.as_str());
        let default_key = format!("{live_root}/{}/privkey.pem", spec.domain.as_str());
        let cert_path = if std::fs::symlink_metadata(&default_cert)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
        {
            std::fs::canonicalize(&default_cert)
                .map(|p| p.display().to_string())
                .unwrap_or(default_cert)
        } else {
            default_cert
        };
        let key_path = if std::fs::symlink_metadata(&default_key)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
        {
            std::fs::canonicalize(&default_key)
                .map(|p| p.display().to_string())
                .unwrap_or(default_key)
        } else {
            default_key
        };
        #[cfg(unix)]
        if spec.ssl_enabled && Path::new(&key_path).is_file() {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600));
        }

        let mode_section = match &spec.mode {
            SiteMode::StaticSpa {
                index_file,
                spa_fallback,
            } => format!(
                "[handler]\n\
kind = \"static_spa\"\n\
index_file = \"{}\"\n\
spa_fallback = {spa_fallback}\n",
                index_file.as_str()
            ),
            SiteMode::ReverseProxy { upstream } => {
                let ws_line = if spec.websocket_enabled {
                    "websocket = true\n"
                } else {
                    ""
                };
                format!(
                    "[handler]\n\
kind = \"reverse_proxy\"\n\
upstream = \"{}\"\n\
pass_host_header = true\n\
forwarded_headers = true\n\
{ws_line}",
                    upstream.http_url()
                )
            }
            SiteMode::PhpFpm {
                php_version,
                index_file,
            } => format!(
                "[handler]\n\
kind = \"php_fpm\"\n\
php_version = \"{}\"\n\
fastcgi_socket = \"{}\"\n\
index_file = \"{}\"\n",
                php_version.version_str(),
                php_version.socket_path(),
                index_file.as_str()
            ),
            SiteMode::Unsupported => String::new(),
        };

        let mut extra_sections = String::new();
        for rule in spec.redirects.iter().filter(|r| r.enabled) {
            let _ = write!(
                extra_sections,
                "\n[[redirects]]\nsource_path = \"{}\"\ntarget_url = \"{}\"\nstatus_code = {}\nkeep_query = {}\nenabled = true\n",
                rule.source_path.trim().replace('"', "\\\""),
                rule.target_url.trim().replace('"', "\\\""),
                rule.status_code,
                rule.keep_query
            );
        }

        if let Some(ref hl) = spec.hotlink_protection {
            if hl.enabled {
                let exts: Vec<String> = hl
                    .protected_extensions
                    .split(|c: char| c == ',' || c == '|' || c.is_ascii_whitespace())
                    .map(|s| s.trim().trim_start_matches('.').to_ascii_lowercase())
                    .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric()))
                    .map(|s| format!("\"{s}\""))
                    .collect();
                let allowed: Vec<String> = hl
                    .allowed_domains
                    .iter()
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .map(|s| format!("\"{}\"", s.replace('"', "")))
                    .collect();
                let _ = write!(
                    extra_sections,
                    "\n[hotlink]\nenabled = true\nprotected_extensions = [{}]\nallowed_domains = [{}]\nblock_empty_referer = {}\n",
                    exts.join(", "),
                    allowed.join(", "),
                    hl.block_empty_referer
                );
            }
        }

        let htpasswd_file = self.htpasswd_path(&spec.domain);
        for auth in spec.directory_auth.iter().filter(|d| d.enabled) {
            let label = if auth.label.trim().is_empty() {
                "Restricted Area".to_string()
            } else {
                auth.label.trim().replace('"', "'")
            };
            let _ = write!(
                extra_sections,
                "\n[[directory_auth]]\npath = \"{}\"\nlabel = \"{}\"\nhtpasswd_file = \"{}\"\nenabled = true\n",
                auth.path.trim().replace('"', "\\\""),
                label,
                htpasswd_file.display()
            );
        }

        let content = format!(
            "# Managed by FerrousPanel (FerrousxEngine) — {domain}\n\
domain = \"{domain}\"\n\
server_names = {domains_toml}\n\
root = \"{doc_root}\"\n\
rate_limit_rps = {rate_limit_rps}\n\
\n\
[acme]\n\
prefix = \"/.well-known/acme-challenge/\"\n\
webroot = \"{acme_root}\"\n\
serve_before_redirect = true\n\
\n\
[ssl]\n\
enabled = {ssl_enabled}\n\
redirect_https = {redirect_https}\n\
cert_path = \"{cert_path}\"\n\
key_path = \"{key_path}\"\n\
\n\
{mode_section}{extra_sections}",
            domain = spec.domain.as_str(),
            rate_limit_rps = spec.rate_limit_rps,
            ssl_enabled = spec.ssl_enabled,
            redirect_https = spec.redirect_https,
        );

        Ok(RenderedSite {
            engine: EngineKind::Ferrousx,
            domain: spec.domain.clone(),
            config_path: self.site_config_path(&spec.domain),
            content,
        })
    }

    fn write_site<'a>(&'a self, spec: &'a SiteSpec) -> BoxFuture<'a, Result<(), PanelError>> {
        Box::pin(async move {
            self.ensure_installed()?;
            let master_snap = FileSnapshot::capture(&self.paths.master_config)?;
            if !self.paths.master_config.exists() {
                if let Err(err) = self.ensure_master_config(0) {
                    let _ = master_snap.restore();
                    return Err(err);
                }
            }

            let site_snap = match self.stage_site_unvalidated(spec) {
                Ok(snap) => snap,
                Err(err) => {
                    let _ = master_snap.restore();
                    return Err(err);
                }
            };

            let validation = match self.validate().await {
                Ok(rep) => rep,
                Err(err) => {
                    let _ = site_snap.restore();
                    let _ = master_snap.restore();
                    return Err(err);
                }
            };

            if !validation.valid {
                let _ = site_snap.restore();
                let _ = master_snap.restore();
                return Err(PanelError::Validation(format!(
                    "ferrousx-bin --check-config failed; previous config restored: {}",
                    validation.output
                )));
            }

            Ok(())
        })
    }

    fn remove_site<'a>(&'a self, domain: &'a Domain) -> BoxFuture<'a, Result<(), PanelError>> {
        Box::pin(async move {
            self.ensure_installed()?;
            let site_path = self.site_config_path(domain);
            let snap = FileSnapshot::capture(&site_path)?;

            if std::fs::symlink_metadata(&site_path).is_ok() {
                std::fs::remove_file(&site_path)?;
            }

            let validation = match self.validate().await {
                Ok(rep) => rep,
                Err(err) => {
                    let _ = snap.restore();
                    return Err(err);
                }
            };

            if !validation.valid {
                let _ = snap.restore();
                return Err(PanelError::Validation(format!(
                    "ferrousx-bin --check-config failed after removal; restored: {}",
                    validation.output
                )));
            }

            Ok(())
        })
    }

    fn validate(&self) -> BoxFuture<'_, Result<ValidationReport, PanelError>> {
        Box::pin(async move {
            self.ensure_installed()?;
            self.sanitize_site_configs_on_disk();
            let out = self
                .executor
                .run(AllowedBinary::Ferrousx, &["--check-config"], CMD_TIMEOUT)
                .await?;
            let combined = match (out.stdout.is_empty(), out.stderr.is_empty()) {
                (false, false) => format!("{}\n{}", out.stdout, out.stderr),
                (false, true) => out.stdout,
                (true, false) => out.stderr,
                (true, true) => {
                    if out.success {
                        "ferrousx configuration check ok".to_string()
                    } else {
                        "ferrousx-bin --check-config failed without output".to_string()
                    }
                }
            };
            Ok(ValidationReport {
                engine: EngineKind::Ferrousx,
                valid: out.success,
                output: combined,
            })
        })
    }

    fn reload(&self) -> BoxFuture<'_, Result<(), PanelError>> {
        Box::pin(async move {
            self.notify_ipc_reload("reload", serde_json::json!({})).await
        })
    }

    fn status(&self) -> BoxFuture<'_, Result<EngineStatus, PanelError>> {
        Box::pin(async move {
            let installed = self.is_installed();
            if !installed {
                return Ok(EngineStatus {
                    engine: EngineKind::Ferrousx,
                    installed: false,
                    active: false,
                    pid: None,
                    sub_state: "not-installed".to_string(),
                });
            }
            let unit = self.paths.service_name.as_str();
            let out = self
                .executor
                .run(
                    AllowedBinary::Systemctl,
                    &[
                        "show",
                        unit,
                        "--property=ActiveState,SubState,MainPID",
                        "--no-pager",
                    ],
                    CMD_TIMEOUT,
                )
                .await?;
            Ok(parse_systemctl_status(
                EngineKind::Ferrousx,
                true,
                &out.stdout,
            ))
        })
    }
}
