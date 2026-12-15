use ferrous_panel::api::contract::{
    DeployWebsiteRequest, OneClickDeployRequest, WebServerEngineType, WebsiteRuntimeType,
};
use ferrous_panel::config::Config;
use ferrous_panel::error::PanelError;
use ferrous_panel::modules::apps::{delete_app_with_options, deploy_app};
use ferrous_panel::modules::extended::{oneclick, software};
use ferrous_panel::modules::ferrous_cms::{
    backup_ferrous_cms_site, derive_fcms_linux_user, probe_ferrous_cms_health,
    update_ferrous_cms_site,
};
use ferrous_panel::modules::ModuleStore;
use ferrous_panel::system::cmd::{AllowedBinary, CmdOutput};
use ferrous_panel::system::paths::SafePath;
use ferrous_panel::webserver::ferrousx::{FerrousxEngine, FerrousxPaths};
use ferrous_panel::webserver::nginx::{NginxEngine, NginxPaths};
use ferrous_panel::webserver::ssl::{SslManager, SslPaths};
use ferrous_panel::webserver::{BoxFuture, CommandExecutor, WebServerManager, WebServerStore};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn ensure(cond: bool, msg: &str) -> TestResult {
    if cond {
        Ok(())
    } else {
        Err(msg.to_string().into())
    }
}

struct TempWorkspace {
    root: PathBuf,
}

impl TempWorkspace {
    fn new(tag: &str) -> TestResult<Self> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "ferrous-panel-fcms-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root)?;
        Ok(Self { root })
    }

    fn path(&self) -> &Path {
        &self.root
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[derive(Debug, Clone)]
struct RecordedCall {
    bin: AllowedBinary,
    args: Vec<String>,
    envs: Vec<(String, String)>,
    stdin_len: usize,
}

#[derive(Debug)]
struct RecordingExecutor {
    available: Vec<AllowedBinary>,
    calls: Mutex<Vec<RecordedCall>>,
}

impl RecordingExecutor {
    fn new(bins: &[AllowedBinary]) -> Self {
        Self {
            available: bins.to_vec(),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn recorded(&self) -> Vec<RecordedCall> {
        self.calls.lock().map(|g| g.clone()).unwrap_or_default()
    }

    fn handle_call(
        &self,
        bin: AllowedBinary,
        args: &[&str],
        envs: &[(&str, &str)],
        stdin_bytes: &[u8],
    ) -> Result<CmdOutput, PanelError> {
        if let Ok(mut guard) = self.calls.lock() {
            guard.push(RecordedCall {
                bin,
                args: args.iter().map(|s| (*s).to_string()).collect(),
                envs: envs
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                    .collect(),
                stdin_len: stdin_bytes.len(),
            });
        }
        if !self.available.contains(&bin) {
            return Err(PanelError::BinaryUnavailable(bin.label()));
        }
        let stdout = match bin {
            AllowedBinary::Nginx => "nginx: configuration file syntax is ok\n".to_string(),
            AllowedBinary::Ferrousx => "ferrousx config ok\n".to_string(),
            AllowedBinary::FerrousCms => {
                if args.contains(&"version") {
                    r#"{"version":"0.2.0","name":"ferrous-cms"}"#.to_string()
                } else if args.contains(&"backup") {
                    if let Some(pos) = args.iter().position(|a| *a == "--output") {
                        if let Some(out_path) = args.get(pos.saturating_add(1)) {
                            if let Some(parent) = Path::new(out_path).parent() {
                                let _ = std::fs::create_dir_all(parent);
                            }
                            let _ =
                                std::fs::write(out_path, b"ZSTD_MOCK_ARCHIVE_PAYLOAD_FERROUS_CMS");
                        }
                    }
                    "backup written\n".to_string()
                } else if args.contains(&"install") {
                    "installed ok\n".to_string()
                } else if args.contains(&"migrate") {
                    "migrated ok\n".to_string()
                } else {
                    String::new()
                }
            }
            _ => String::new(),
        };
        Ok(CmdOutput {
            exit_code: Some(0),
            success: true,
            stdout,
            stderr: String::new(),
        })
    }
}

impl CommandExecutor for RecordingExecutor {
    fn is_binary_available(&self, bin: AllowedBinary) -> bool {
        self.available.contains(&bin)
    }

    fn run<'a>(
        &'a self,
        bin: AllowedBinary,
        args: &'a [&'a str],
        _timeout: Duration,
    ) -> BoxFuture<'a, Result<CmdOutput, PanelError>> {
        let res = self.handle_call(bin, args, &[], &[]);
        Box::pin(async move { res })
    }

    fn run_with_env<'a>(
        &'a self,
        bin: AllowedBinary,
        args: &'a [&'a str],
        envs: &'a [(&'a str, &'a str)],
        _cwd: Option<&'a Path>,
        _timeout: Duration,
    ) -> BoxFuture<'a, Result<CmdOutput, PanelError>> {
        let res = self.handle_call(bin, args, envs, &[]);
        Box::pin(async move { res })
    }

    fn run_with_stdin<'a>(
        &'a self,
        bin: AllowedBinary,
        args: &'a [&'a str],
        stdin_bytes: &'a [u8],
        _timeout: Duration,
    ) -> BoxFuture<'a, Result<CmdOutput, PanelError>> {
        let res = self.handle_call(bin, args, &[], stdin_bytes);
        Box::pin(async move { res })
    }

    fn run_with_env_and_stdin<'a>(
        &'a self,
        bin: AllowedBinary,
        args: &'a [&'a str],
        envs: &'a [(&'a str, &str)],
        _cwd: Option<&'a Path>,
        stdin_bytes: &'a [u8],
        _timeout: Duration,
    ) -> BoxFuture<'a, Result<CmdOutput, PanelError>> {
        let res = self.handle_call(bin, args, envs, stdin_bytes);
        Box::pin(async move { res })
    }
}

fn build_manager(
    ws: &TempWorkspace,
    exec: Arc<dyn CommandExecutor>,
) -> TestResult<WebServerManager> {
    let ws_store = WebServerStore::open(&ws.path().join("panel.db"))?;
    let acme = SafePath::under_root(ws.path(), "acme")?;
    let le_live = SafePath::under_root(ws.path(), "le/live")?;
    std::fs::create_dir_all(acme.as_path())?;
    std::fs::create_dir_all(le_live.as_path())?;
    Ok(WebServerManager::with_components(
        ws_store,
        NginxEngine::new(
            NginxPaths::for_dirs(
                ws.path().join("ngx/avail"),
                ws.path().join("ngx/enabled"),
                acme.clone(),
                le_live.clone(),
            )?,
            Arc::clone(&exec),
        ),
        FerrousxEngine::new(
            FerrousxPaths::for_dirs(
                ws.path().join("fx/ferrousx.toml"),
                ws.path().join("fx/sites"),
                acme.clone(),
                le_live.clone(),
            )?,
            Arc::clone(&exec),
        ),
        SslManager::new(
            SslPaths::for_dirs(
                acme,
                le_live,
                PathBuf::from("/usr/local/bin/ferrous-panel"),
                ws.path().join("sys/renew.service"),
                ws.path().join("sys/renew.timer"),
            ),
            Arc::clone(&exec),
        ),
        exec,
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 80),
    ))
}

#[test]
fn ferrous_cms_oneclick_per_site_isolation_dual_proxy_and_lifecycle() -> TestResult {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(async {
        let ws = TempWorkspace::new("lifecycle")?;
        let wwwroot = ws.path().join("wwwroot");
        std::fs::create_dir_all(&wwwroot)?;
        let cfg = Config::for_test(ws.path().to_path_buf(), wwwroot.clone());
        let store = ModuleStore::open(&ws.path().join("panel.db"))?;

        let rec = Arc::new(RecordingExecutor::new(&[
            AllowedBinary::Systemctl,
            AllowedBinary::Nginx,
            AllowedBinary::Ferrousx,
            AllowedBinary::Psql,
            AllowedBinary::FerrousCms,
        ]));
        let exec: Arc<dyn CommandExecutor> = rec.clone();
        let ws_mgr = build_manager(&ws, Arc::clone(&exec))?;

        // 1. Catalog exposes tpl-ferrous-cms & pkg-ferrous-cms
        let templates = oneclick::list_oneclick_templates();
        ensure(
            templates.iter().any(|t| t.id == "tpl-ferrous-cms"),
            "tpl-ferrous-cms must be present in 1-Click template catalog",
        )?;
        let pkgs = software::list_software_packages(&store, &cfg, exec.as_ref()).await?;
        ensure(
            pkgs.iter().any(|p| p.id == "pkg-ferrous-cms"),
            "pkg-ferrous-cms must be present in software catalog",
        )?;

        // 2. Direct deploy_app must strictly forbid system_user="root"
        let root_reject = deploy_app(
            DeployWebsiteRequest {
                name: "Forbidden Root".to_string(),
                framework: WebsiteRuntimeType::AxumRust,
                domain: "forbid-root.example.vn".to_string(),
                aliases: Vec::new(),
                internal_port: 8199,
                working_dir: String::new(),
                run_sub_dir: "/".to_string(),
                exec_command: "/usr/local/bin/ferrous-cms serve".to_string(),
                workers: 1,
                memory_limit_mb: 256,
                ssl_enabled: false,
                http3_quic: false,
                websocket_enabled: true,
                rate_limit_rps: 0,
                create_database: false,
                db_engine: String::new(),
                db_name: String::new(),
                db_user: String::new(),
                db_password: String::new(),
                create_ftp: false,
                ftp_user: String::new(),
                git_repo_url: String::new(),
                git_branch: String::new(),
                build_script: String::new(),
                web_server_engine: Some(WebServerEngineType::FerrousX),
                system_user: Some("root".to_string()),
                cms_kind: Some("ferrous-cms".to_string()),
                extra_env_vars: Vec::new(),
            },
            &store,
            &cfg,
            &ws_mgr,
        )
        .await;
        ensure(
            matches!(root_reject, Err(PanelError::Forbidden(_))),
            &format!("deploy_app must reject system_user=root, got: {root_reject:?}"),
        )?;

        // 3. 1-Click deploy Site #1: News + PostgreSQL + FerrousX
        let site1 = oneclick::deploy_oneclick(
            OneClickDeployRequest {
                template_id: "tpl-ferrous-cms".to_string(),
                domain: "news.example.vn".to_string(),
                site_title: Some("Tin tức Ferrous".to_string()),
                admin_email: Some("editor@news.example.vn".to_string()),
                admin_user: Some("chief_editor".to_string()),
                admin_password: None,
                create_db: true,
                enable_ssl: false,
                web_server_engine: Some(WebServerEngineType::FerrousX),
                auto_install_deps: false,
                source_url: None,
                cms_profile: Some("news".to_string()),
            },
            &store,
            &cfg,
            &ws_mgr,
        )
        .await?;

        let expected_user1 = derive_fcms_linux_user("news.example.vn")?;
        ensure(
            site1.system_user.as_deref() == Some(expected_user1.as_str()),
            "site1 must use dedicated fcms_news_example_vn Linux user",
        )?;
        ensure(
            site1.cms_kind.as_deref() == Some("ferrous-cms"),
            "site1 must set cms_kind = ferrous-cms",
        )?;
        ensure(
            site1.internal_port >= 8090,
            "site1 internal port must be allocated in >=8090 loopback range",
        )?;

        // Verify cms.toml has bind_addr & zero secrets
        let toml1_path = wwwroot.join("news.example.vn/cms.toml");
        let toml1 = std::fs::read_to_string(&toml1_path)?;
        ensure(
            toml1.contains(&format!("bind_addr = \"127.0.0.1:{}\"", site1.internal_port)),
            "cms.toml must match allocated loopback port",
        )?;
        ensure(
            !toml1.contains("DATABASE_URL") && !toml1.contains("postgres://"),
            "cms.toml must never contain secret DATABASE_URL credentials",
        )?;

        // Verify hardened systemd unit uses User=fcms_... and ProtectSystem=strict
        let unit1_path = cfg.systemd_unit_dir.join(&site1.systemd_unit);
        let unit1_text = std::fs::read_to_string(&unit1_path)?;
        ensure(
            unit1_text.contains(&format!("User={}", expected_user1.as_str()))
                && unit1_text.contains(&format!("Group={}", expected_user1.as_str()))
                && unit1_text.contains("ProtectSystem=strict")
                && unit1_text.contains("CapabilityBoundingSet=")
                && unit1_text.contains("NoNewPrivileges=true")
                && !unit1_text.contains("User=root"),
            "systemd unit must isolate site under fcms_<slug> with strict sandboxing",
        )?;

        // Verify 0600 EnvironmentFile contains PostgreSQL DATABASE_URL
        let unit1_stem = site1
            .systemd_unit
            .strip_suffix(".service")
            .unwrap_or(&site1.systemd_unit);
        let env1_path = cfg
            .data_dir
            .join("app-env")
            .join(format!("{unit1_stem}.env"));
        let env1_text = std::fs::read_to_string(&env1_path)?;
        ensure(
            env1_text.contains("DATABASE_URL=") && env1_text.contains("postgres://"),
            "0600 systemd env file must carry PostgreSQL DATABASE_URL",
        )?;

        // Verify FerrousX reverse proxy config exists
        let fx_vhost = ws.path().join("fx/sites/news.example.vn.toml");
        let fx_text = std::fs::read_to_string(&fx_vhost)?;
        ensure(
            fx_text.contains(&format!("127.0.0.1:{}", site1.internal_port)),
            "FerrousX vhost must reverse-proxy to site1 internal port",
        )?;

        // Verify CLI install received password ONLY via STDIN and DATABASE_URL ONLY via env (never argv)
        let install_calls: Vec<_> = rec
            .recorded()
            .into_iter()
            .filter(|c| c.bin == AllowedBinary::FerrousCms && c.args.iter().any(|a| a == "install"))
            .collect();
        ensure(
            install_calls.len() == 1,
            "ferrous-cms install must be invoked once during 1-click deploy",
        )?;
        let install_call = install_calls
            .first()
            .ok_or("missing install call")?;
        ensure(
            install_call.stdin_len >= 10,
            "admin password must be passed over STDIN",
        )?;
        ensure(
            install_call.args.iter().any(|a| a == "--admin-pass-stdin"),
            "install must pass --admin-pass-stdin flag",
        )?;
        ensure(
            !install_call.args.iter().any(|a| a.contains("postgres://") || a == "--database-url"),
            "DATABASE_URL must never be exposed via CLI argv",
        )?;
        ensure(
            install_call
                .envs
                .iter()
                .any(|(k, v)| k == "DATABASE_URL" && v.starts_with("postgres://")),
            "DATABASE_URL must be passed cleanly via child environment",
        )?;

        // Verify one-time response carries adminPassword, while SQLite persisted copy strips it
        let resp_summary = site1
            .setup_summary
            .as_ref()
            .ok_or("site1 must return setup_summary")?;
        ensure(resp_summary.auto_installed, "auto_installed must be true")?;
        ensure(
            resp_summary.admin_password.as_deref().is_some_and(|p| p.len() >= 10),
            "one-time response must expose generated admin password",
        )?;
        let stored_site1 = store
            .get_app(&site1.id)?
            .ok_or("site1 must be persisted in SQLite")?;
        ensure(
            stored_site1
                .setup_summary
                .as_ref()
                .and_then(|s| s.admin_password.as_ref())
                .is_none(),
            "plaintext admin_password must NEVER be stored in SQLite",
        )?;

        // 4. 1-Click deploy Site #2: Shop + SQLite 3 WAL + Nginx 1.26 (tests dual web server & dynamic port!)
        let site2 = oneclick::deploy_oneclick(
            OneClickDeployRequest {
                template_id: "tpl-ferrous-cms".to_string(),
                domain: "shop.example.vn".to_string(),
                site_title: Some("Cửa hàng Ferrous".to_string()),
                admin_email: Some("owner@shop.example.vn".to_string()),
                admin_user: Some("shopadmin".to_string()),
                admin_password: Some("StrongShopPass#2026".to_string()),
                create_db: false,
                enable_ssl: false,
                web_server_engine: Some(WebServerEngineType::Nginx),
                auto_install_deps: false,
                source_url: None,
                cms_profile: Some("shop".to_string()),
            },
            &store,
            &cfg,
            &ws_mgr,
        )
        .await?;

        ensure(
            site2.internal_port != site1.internal_port && site2.internal_port >= 8090,
            "second FerrousCMS site must automatically receive a distinct loopback port",
        )?;
        ensure(
            site2.system_user.as_deref() == Some("fcms_shop_example_vn"),
            "site2 must get its own isolated Linux user fcms_shop_example_vn",
        )?;
        let ngx_vhost = ws.path().join("ngx/avail/shop.example.vn.conf");
        let ngx_text = std::fs::read_to_string(&ngx_vhost)?;
        ensure(
            ngx_text.contains(&format!("127.0.0.1:{}", site2.internal_port)),
            "Nginx vhost must reverse-proxy to site2 internal port",
        )?;
        let unit2_stem = site2
            .systemd_unit
            .strip_suffix(".service")
            .unwrap_or(&site2.systemd_unit);
        let env2_path = cfg
            .data_dir
            .join("app-env")
            .join(format!("{unit2_stem}.env"));
        let env2_text = std::fs::read_to_string(&env2_path)?;
        ensure(
            env2_text.contains("DATABASE_URL=") && env2_text.contains("sqlite://"),
            "SQLite mode must inject sqlite:// DATABASE_URL into 0600 env file",
        )?;

        // 5. Health probe against a real loopback HTTP /healthz listener
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let mock_port = listener.local_addr()?.port();
        let mut site1_for_health = stored_site1.clone();
        site1_for_health.internal_port = mock_port;
        store.upsert_app(&site1_for_health)?;

        let server_task = tokio::spawn(async move {
            for _ in 0..3 {
                if let Ok((mut sock, _)) = listener.accept().await {
                    let mut req_buf = [0u8; 512];
                    let _ = sock.read(&mut req_buf).await;
                    let body = r#"{"status":"ok","version":"0.2.0","dbDriver":"postgres","installed":true,"uptimeSeconds":120,"activeModules":["news"],"activeTheme":"ferrous-press"}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    let _ = sock.shutdown().await;
                }
            }
        });

        let health = probe_ferrous_cms_health(&site1.id, &store).await?;
        ensure(health.reachable && health.status == "ok", "healthz probe must report reachable ok")?;
        ensure(health.version == "0.2.0", "healthz version must match")?;
        ensure(health.db_driver == "postgres", "healthz dbDriver must match")?;
        ensure(health.active_theme == "ferrous-press", "healthz activeTheme must match")?;
        ensure(health.active_modules == vec!["news".to_string()], "healthz activeModules must match")?;

        // 6. Backup via ferrous-cms CLI & verify SHA-256 + backup ledger
        let backup = backup_ferrous_cms_site(&site1.id, &store, &cfg, &ws_mgr).await?;
        ensure(backup.sha256.len() == 64, "backup must compute 64-hex SHA-256 digest")?;
        ensure(Path::new(&backup.path).is_file(), "backup .tar.zst artifact must exist")?;
        let ledger = store.list_backups()?;
        ensure(
            ledger.iter().any(|b| b.filename == backup.filename && b.sha256 == backup.sha256),
            "backup must be registered in Panel backup ledger",
        )?;

        // 7. Update & Migrate via ferrous-cms CLI + systemctl restart + post-update /healthz
        let updated = update_ferrous_cms_site(&site1.id, &store, &cfg, &ws_mgr).await?;
        ensure(updated.migrated, "update must execute ferrous-cms migrate")?;
        ensure(updated.restarted, "update must restart systemd service")?;
        ensure(updated.healthy, "post-update /healthz must report healthy")?;
        ensure(updated.new_version == "0.2.0", "update must report new version")?;
        server_task.abort();

        // 8. Clean Uninstall removes systemd unit, 0600 env file, and vhost
        let _ = delete_app_with_options(&site1.id, true, true, &store, &cfg, &ws_mgr).await?;
        ensure(!unit1_path.exists(), "uninstall must remove systemd unit file")?;
        ensure(!env1_path.exists(), "uninstall must remove 0600 env file")?;
        ensure(!fx_vhost.exists(), "uninstall must remove FerrousX vhost")?;

        Ok(())
    })
}
