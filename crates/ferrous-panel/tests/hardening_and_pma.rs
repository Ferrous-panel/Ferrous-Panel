#![forbid(unsafe_code)]

use actix_web::body::to_bytes;
use actix_web::http::{header, StatusCode};
use actix_web::middleware::from_fn;
use actix_web::test::{init_service, try_call_service, TestRequest};
use actix_web::{web, App};
use anyhow::{bail, Context, Result};
use ferrous_panel::auth::middleware::{security_headers_middleware, SESSION_COOKIE_NAME};
use ferrous_panel::config::Config;
use ferrous_panel::configure_app;
use ferrous_panel::error::PanelError;
use ferrous_panel::state::AppState;
use ferrous_panel::system::cmd::{AllowedBinary, CmdOutput};
use ferrous_panel::system::paths::SafePath;
use ferrous_panel::system::validate::{validate_panel_port, Domain};
use ferrous_panel::webserver::ferrousx::{FerrousxEngine, FerrousxPaths};
use ferrous_panel::webserver::nginx::{NginxEngine, NginxPaths};
use ferrous_panel::webserver::ssl::{SslManager, SslPaths};
use ferrous_panel::webserver::{
    BoxFuture, CommandExecutor, SystemCommandExecutor, WebServerManager, WebServerStore,
};
use rand::rngs::OsRng;
use rand::RngCore;
use serde_json::{json, Value};
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

fn ensure(cond: bool, msg: &str) -> Result<()> {
    if cond {
        Ok(())
    } else {
        bail!("{msg}")
    }
}

fn ensure_eq<T: PartialEq + std::fmt::Debug>(actual: &T, expected: &T, label: &str) -> Result<()> {
    if actual == expected {
        Ok(())
    } else {
        bail!("{label} mismatch:\nexpected: {expected:?}\nactual:   {actual:?}")
    }
}

fn run_async<F: Future<Output = Result<()>>>(fut: F) -> Result<()> {
    let rt = actix_web::rt::Runtime::new().context("failed to start test runtime")?;
    rt.block_on(fut)
}

async fn read_body_bytes<B>(body: B) -> Result<Vec<u8>>
where
    B: actix_web::body::MessageBody,
    B::Error: std::fmt::Display,
{
    let b = to_bytes(body)
        .await
        .map_err(|e| anyhow::anyhow!("failed to read HTTP body: {e}"))?;
    Ok(b.to_vec())
}

#[derive(Debug)]
struct TempWorkspace {
    dir: PathBuf,
}

impl TempWorkspace {
    fn new(prefix: &str) -> Result<Self> {
        let mut suffix = [0u8; 8];
        OsRng
            .try_fill_bytes(&mut suffix)
            .map_err(|_| anyhow::anyhow!("OsRng unavailable"))?;
        let mut hex = String::with_capacity(16);
        for b in suffix {
            use std::fmt::Write as _;
            let _ = write!(hex, "{b:02x}");
        }
        let dir = std::env::temp_dir().join(format!("ferrous-panel-harden-{prefix}-{hex}"));
        std::fs::create_dir_all(&dir)?;
        Ok(Self { dir })
    }

    fn path(&self) -> &Path {
        &self.dir
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[derive(Debug, Default)]
struct MinimalMockExecutor;

impl CommandExecutor for MinimalMockExecutor {
    fn is_binary_available(&self, bin: AllowedBinary) -> bool {
        matches!(
            bin,
            AllowedBinary::Nginx
                | AllowedBinary::Systemctl
                | AllowedBinary::Tar
                | AllowedBinary::Certbot
        )
    }

    fn run<'a>(
        &'a self,
        bin: AllowedBinary,
        _args: &'a [&'a str],
        _timeout: Duration,
    ) -> BoxFuture<'a, Result<CmdOutput, PanelError>> {
        Box::pin(async move {
            let stdout = match bin {
                AllowedBinary::Systemctl => {
                    "ActiveState=active\nSubState=running\nMainPID=4242\nMemoryCurrent=33554432\n"
                        .to_string()
                }
                _ => String::new(),
            };
            Ok(CmdOutput {
                exit_code: Some(0),
                success: true,
                stdout,
                stderr: String::new(),
            })
        })
    }

    fn http_probe<'a>(
        &'a self,
        connect_addr: SocketAddr,
        host: &'a Domain,
        timeout: Duration,
    ) -> BoxFuture<'a, Result<u16, PanelError>> {
        static REAL: SystemCommandExecutor = SystemCommandExecutor;
        REAL.http_probe(connect_addr, host, timeout)
    }
}

fn setup_test_state(ws: &TempWorkspace) -> Result<(Config, web::Data<AppState>, String)> {
    let data_dir = ws.path().join("data");
    let wwwroot = ws.path().join("wwwroot");
    std::fs::create_dir_all(&data_dir)?;
    std::fs::create_dir_all(&wwwroot)?;

    let cfg = Config::for_test(data_dir, wwwroot);
    let dyn_exec: Arc<dyn CommandExecutor> = Arc::new(MinimalMockExecutor);
    let acme = SafePath::under_root(ws.path(), "acme")?;
    let le_live = SafePath::under_root(ws.path(), "letsencrypt/live")?;

    let nginx_paths = NginxPaths::for_dirs(
        ws.path().join("nginx/sites-available"),
        ws.path().join("nginx/sites-enabled"),
        acme.clone(),
        le_live.clone(),
    )?;
    let fx_paths = FerrousxPaths::for_dirs(
        ws.path().join("ferrousx/ferrousx.toml"),
        ws.path().join("ferrousx/sites"),
        acme.clone(),
        le_live.clone(),
    )?;
    let ssl_paths = SslPaths::for_dirs(
        acme,
        le_live,
        PathBuf::from("/usr/local/bin/ferrous-panel"),
        ws.path().join("systemd/ferrous-certbot-renew.service"),
        ws.path().join("systemd/ferrous-certbot-renew.timer"),
    );

    let ws_store = WebServerStore::open(&cfg.db_path())?;
    let probe_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 18080);
    let ws_mgr = WebServerManager::with_components(
        ws_store,
        NginxEngine::new(nginx_paths, Arc::clone(&dyn_exec)),
        FerrousxEngine::new(fx_paths, Arc::clone(&dyn_exec)),
        SslManager::new(ssl_paths, Arc::clone(&dyn_exec)),
        dyn_exec,
        probe_addr,
    );

    let (state, initial_pw) = AppState::init_with_webserver(cfg.clone(), ws_mgr)?;
    let pw = initial_pw
        .map(|s| s.expose().to_string())
        .context("expected initial admin password on fresh test state")?;
    Ok((cfg, web::Data::new(state), pw))
}

#[test]
fn pure_rust_sqlite_and_phpadmin_api_roundtrip() -> Result<()> {
    run_async(async {
        let ws = TempWorkspace::new("sqlite-pma")?;
        let (_cfg, state, password) = setup_test_state(&ws)?;
        let app = init_service(App::new().configure(move |cfg| configure_app(cfg, state))).await;

        // 1. Login via canonical /FPDatabase/api/auth/login (and verify legacy /phpadmin/api/health alias stays alive)
        let legacy_health_req = TestRequest::get().uri("/phpadmin/api/health").to_request();
        let legacy_health_resp = try_call_service(&app, legacy_health_req)
            .await
            .map_err(|e| anyhow::anyhow!("legacy /phpadmin/api/health failed: {e}"))?;
        ensure_eq(
            &legacy_health_resp.status(),
            &StatusCode::OK,
            "legacy /phpadmin/api/health status",
        )?;

        let login_req = TestRequest::post()
            .uri("/FPDatabase/api/auth/login")
            .set_json(json!({
                "username": "admin_ferrous",
                "password": password,
                "rememberMe": false
            }))
            .to_request();
        let login_resp = try_call_service(&app, login_req)
            .await
            .map_err(|e| anyhow::anyhow!("login failed: {e}"))?;
        ensure_eq(&login_resp.status(), &StatusCode::OK, "fpdatabase login status")?;
        let login_body: Value = serde_json::from_slice(&read_body_bytes(login_resp.into_body()).await?)?;
        let token = login_body["token"]
            .as_str()
            .context("missing session token")?
            .to_string();
        let auth_hdr = format!("Bearer {token}");

        // 2. Embedded Pure-Rust FPSql & Database UI renders on /FPDatabase/
        let ui_req = TestRequest::get().uri("/FPDatabase/").to_request();
        let ui_resp = try_call_service(&app, ui_req)
            .await
            .map_err(|e| anyhow::anyhow!("FPDatabase ui failed: {e}"))?;
        ensure_eq(&ui_resp.status(), &StatusCode::OK, "FPDatabase html status")?;
        let ui_html = String::from_utf8_lossy(&read_body_bytes(ui_resp.into_body()).await?).to_string();
        ensure(
            ui_html.contains("FerrousAdmin") && ui_html.contains("/FPDatabase/api"),
            "expected FerrousAdmin HTML UI on /FPDatabase/",
        )?;

        // 3. Create Pure-Rust SQLite 3 database via /FPDatabase/api/databases
        let create_req = TestRequest::post()
            .uri("/FPDatabase/api/databases")
            .insert_header((header::AUTHORIZATION, auth_hdr.clone()))
            .set_json(json!({
                "name": "app_store_db",
                "engine": "SQLite 3 (WAL · Pure Rust)",
                "username": "app_usr",
                "collation": "UTF-8",
                "linkedAppId": ""
            }))
            .to_request();
        let create_resp = try_call_service(&app, create_req)
            .await
            .map_err(|e| anyhow::anyhow!("create sqlite db failed: {e}"))?;
        ensure_eq(
            &create_resp.status(),
            &StatusCode::OK,
            "create sqlite status",
        )?;
        let dbs: Value = serde_json::from_slice(&read_body_bytes(create_resp.into_body()).await?)?;
        let db_id = dbs
            .as_array()
            .and_then(|arr| arr.first())
            .and_then(|d| d["id"].as_str())
            .context("expected created sqlite database id")?
            .to_string();

        // 4. Execute SQL DDL + INSERT via /FPDatabase/api/databases/{id}/query
        let ddl_req = TestRequest::post()
            .uri(&format!("/FPDatabase/api/databases/{db_id}/query"))
            .insert_header((header::AUTHORIZATION, auth_hdr.clone()))
            .set_json(json!({
                "query": "CREATE TABLE users (id INTEGER PRIMARY KEY, email TEXT NOT NULL); INSERT INTO users (email) VALUES ('alice@ferrous.local');"
            }))
            .to_request();
        let ddl_resp = try_call_service(&app, ddl_req)
            .await
            .map_err(|e| anyhow::anyhow!("ddl query failed: {e}"))?;
        ensure_eq(&ddl_resp.status(), &StatusCode::OK, "ddl status")?;
        let ddl_json: Value = serde_json::from_slice(&read_body_bytes(ddl_resp.into_body()).await?)?;
        ensure_eq(&ddl_json["success"], &Value::Bool(true), "ddl success")?;

        // 5. Browse paginated rows via /FPDatabase/api/databases/{id}/tables/users/rows
        let browse_req = TestRequest::get()
            .uri(&format!("/FPDatabase/api/databases/{db_id}/tables/users/rows?limit=50&offset=0"))
            .insert_header((header::AUTHORIZATION, auth_hdr.clone()))
            .to_request();
        let browse_resp = try_call_service(&app, browse_req)
            .await
            .map_err(|e| anyhow::anyhow!("browse rows failed: {e}"))?;
        ensure_eq(&browse_resp.status(), &StatusCode::OK, "browse rows status")?;
        let browse_json: Value = serde_json::from_slice(&read_body_bytes(browse_resp.into_body()).await?)?;
        ensure_eq(
            &browse_json["rows"][0]["email"],
            &Value::String("alice@ferrous.local".to_string()),
            "browsed email row",
        )?;

        // 6. Export raw SQL attachment via ?download=1
        let export_req = TestRequest::get()
            .uri(&format!("/FPDatabase/api/databases/{db_id}/export?download=1"))
            .insert_header((header::AUTHORIZATION, auth_hdr.clone()))
            .to_request();
        let export_resp = try_call_service(&app, export_req)
            .await
            .map_err(|e| anyhow::anyhow!("export download failed: {e}"))?;
        ensure_eq(&export_resp.status(), &StatusCode::OK, "export status")?;
        let disp = export_resp
            .headers()
            .get(header::CONTENT_DISPOSITION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        ensure(
            disp.contains("attachment; filename="),
            "expected Content-Disposition attachment header",
        )?;
        let dump_sql = String::from_utf8_lossy(&read_body_bytes(export_resp.into_body()).await?).to_string();
        ensure(
            dump_sql.contains("alice@ferrous.local"),
            "expected dumped SQL to contain inserted row",
        )?;

        // 7. Import raw UTF-8 SQL directly (non-JSON body) via /FPDatabase/api/databases/{id}/import
        let import_req = TestRequest::post()
            .uri(&format!("/FPDatabase/api/databases/{db_id}/import"))
            .insert_header((header::AUTHORIZATION, auth_hdr))
            .insert_header((header::CONTENT_TYPE, "application/sql"))
            .set_payload("INSERT INTO users (email) VALUES ('bob@ferrous.local');")
            .to_request();
        let import_resp = try_call_service(&app, import_req)
            .await
            .map_err(|e| anyhow::anyhow!("raw sql import failed: {e}"))?;
        ensure_eq(&import_resp.status(), &StatusCode::OK, "import status")?;
        let import_json: Value = serde_json::from_slice(&read_body_bytes(import_resp.into_body()).await?)?;
        ensure_eq(&import_json["success"], &Value::Bool(true), "import success")?;

        Ok(())
    })
}

#[test]
fn security_headers_csrf_guard_audit_logs_and_port_protection() -> Result<()> {
    // Panel port 80 and 443 must ALWAYS be rejected (reserved for websites)
    ensure(
        validate_panel_port(80).is_err(),
        "port 80 must be rejected as panel port",
    )?;
    ensure(
        validate_panel_port(443).is_err(),
        "port 443 must be rejected as panel port",
    )?;
    ensure(
        validate_panel_port(8443).is_ok(),
        "port 8443 must be accepted as default panel port",
    )?;

    run_async(async {
        let ws = TempWorkspace::new("sec-audit")?;
        let (_cfg, state, password) = setup_test_state(&ws)?;
        let app = init_service(
            App::new()
                .wrap(from_fn(security_headers_middleware))
                .configure(move |cfg| configure_app(cfg, state)),
        )
        .await;

        // 1. Public /api/health returns security headers
        let health_req = TestRequest::get().uri("/api/health").to_request();
        let health_resp = try_call_service(&app, health_req)
            .await
            .map_err(|e| anyhow::anyhow!("health call failed: {e}"))?;
        ensure_eq(&health_resp.status(), &StatusCode::OK, "health status")?;
        let nosniff = health_resp
            .headers()
            .get("x-content-type-options")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        ensure_eq(&nosniff, &"nosniff", "x-content-type-options header")?;

        // 2. Login to get session token
        let login_req = TestRequest::post()
            .uri("/api/auth/login")
            .set_json(json!({
                "username": "admin_ferrous",
                "password": password,
                "rememberMe": false
            }))
            .to_request();
        let login_resp = try_call_service(&app, login_req)
            .await
            .map_err(|e| anyhow::anyhow!("login failed: {e}"))?;
        ensure_eq(&login_resp.status(), &StatusCode::OK, "login status")?;
        let login_body: Value = serde_json::from_slice(&read_body_bytes(login_resp.into_body()).await?)?;
        let token = login_body["token"]
            .as_str()
            .context("missing token")?
            .to_string();

        // 3. Cookie-authenticated cross-origin POST must be blocked with 403 Forbidden
        let csrf_req = TestRequest::post()
            .uri("/api/jobs/cpanel/backups")
            .insert_header((header::HOST, "panel.example.com:8443"))
            .insert_header((header::ORIGIN, "https://attacker.invalid"))
            .insert_header((header::COOKIE, format!("{SESSION_COOKIE_NAME}={token}")))
            .set_json(json!({ "targetApp": "demo.example.com", "databaseIncluded": "" }))
            .to_request();
        let csrf_resp = try_call_service(&app, csrf_req)
            .await
            .map_err(|e| anyhow::anyhow!("csrf probe failed: {e}"))?;
        ensure_eq(
            &csrf_resp.status(),
            &StatusCode::FORBIDDEN,
            "cross-origin cookie POST must return 403",
        )?;

        // 4. GET /api/security/audit-logs returns recorded AUTH_LOGIN_SUCCESS entry
        let audit_req = TestRequest::get()
            .uri("/api/security/audit-logs?limit=25")
            .insert_header((header::AUTHORIZATION, format!("Bearer {token}")))
            .to_request();
        let audit_resp = try_call_service(&app, audit_req)
            .await
            .map_err(|e| anyhow::anyhow!("audit logs request failed: {e}"))?;
        ensure_eq(&audit_resp.status(), &StatusCode::OK, "audit logs status")?;
        let logs: Value = serde_json::from_slice(&read_body_bytes(audit_resp.into_body()).await?)?;
        let has_login_log = logs
            .as_array()
            .map(|arr| arr.iter().any(|row| row["action"] == "AUTH_LOGIN_SUCCESS"))
            .unwrap_or(false);
        ensure(has_login_log, "expected AUTH_LOGIN_SUCCESS in audit logs")?;

        Ok(())
    })
}

#[test]
fn background_jobs_and_raw_file_upload_flow() -> Result<()> {
    run_async(async {
        let ws = TempWorkspace::new("jobs-upload")?;
        let (cfg, state, password) = setup_test_state(&ws)?;
        let app = init_service(App::new().configure(move |cfg| configure_app(cfg, state))).await;

        let login_req = TestRequest::post()
            .uri("/api/auth/login")
            .set_json(json!({
                "username": "admin_ferrous",
                "password": password,
                "rememberMe": false
            }))
            .to_request();
        let login_resp = try_call_service(&app, login_req)
            .await
            .map_err(|e| anyhow::anyhow!("login failed: {e}"))?;
        let login_body: Value = serde_json::from_slice(&read_body_bytes(login_resp.into_body()).await?)?;
        let token = login_body["token"]
            .as_str()
            .context("missing token")?
            .to_string();
        let auth_hdr = format!("Bearer {token}");

        // 1. Unknown app ID on async job returns 404 immediately
        let missing_job_req = TestRequest::post()
            .uri("/api/jobs/apps/does-not-exist/rebuild")
            .insert_header((header::AUTHORIZATION, auth_hdr.clone()))
            .to_request();
        let missing_job_resp = try_call_service(&app, missing_job_req)
            .await
            .map_err(|e| anyhow::anyhow!("missing job request failed: {e}"))?;
        ensure_eq(
            &missing_job_resp.status(),
            &StatusCode::NOT_FOUND,
            "unknown app rebuild job must return 404",
        )?;

        // 2. Deploy a test website so we have a real app_id and wwwroot directory
        let deploy_req = TestRequest::post()
            .uri("/api/apps")
            .insert_header((header::AUTHORIZATION, auth_hdr.clone()))
            .set_json(json!({
                "name": "Jobs Demo",
                "framework": "Static HTML / SPA",
                "domain": "jobs-demo.example.com",
                "aliases": [],
                "internalPort": 8080,
                "workingDir": "",
                "runSubDir": "",
                "execCommand": "",
                "workers": 1,
                "memoryLimitMb": 128,
                "sslEnabled": false,
                "http3Quic": false,
                "websocketEnabled": false,
                "rateLimitRps": 0,
                "createDatabase": false,
                "dbEngine": "",
                "dbName": "",
                "dbUser": "",
                "dbPassword": "",
                "createFtp": false,
                "ftpUser": "",
                "gitRepoUrl": "",
                "gitBranch": "main"
            }))
            .to_request();
        let deploy_resp = try_call_service(&app, deploy_req)
            .await
            .map_err(|e| anyhow::anyhow!("deploy app failed: {e}"))?;
        ensure_eq(&deploy_resp.status(), &StatusCode::OK, "deploy app status")?;
        let app_val: Value = serde_json::from_slice(&read_body_bytes(deploy_resp.into_body()).await?)?;
        let app_id = app_val["id"]
            .as_str()
            .context("expected deployed app id")?
            .to_string();

        // 3. Queue background rebuild job -> 202 Accepted + poll to completion
        let start_job_req = TestRequest::post()
            .uri(&format!("/api/jobs/apps/{app_id}/rebuild"))
            .insert_header((header::AUTHORIZATION, auth_hdr.clone()))
            .to_request();
        let start_job_resp = try_call_service(&app, start_job_req)
            .await
            .map_err(|e| anyhow::anyhow!("start rebuild job failed: {e}"))?;
        ensure_eq(
            &start_job_resp.status(),
            &StatusCode::ACCEPTED,
            "rebuild job must return 202 Accepted",
        )?;
        let job_val: Value = serde_json::from_slice(&read_body_bytes(start_job_resp.into_body()).await?)?;
        let job_id = job_val["id"]
            .as_str()
            .context("missing job id")?
            .to_string();
        ensure(job_id.starts_with("job-"), "job id must have job- prefix")?;

        let mut offset = 0u64;
        let mut job_done = false;
        for _ in 0..8 {
            let poll_req = TestRequest::get()
                .uri(&format!("/api/jobs/{job_id}/poll?offset={offset}&waitMs=3000"))
                .insert_header((header::AUTHORIZATION, auth_hdr.clone()))
                .to_request();
            let poll_resp = try_call_service(&app, poll_req)
                .await
                .map_err(|e| anyhow::anyhow!("poll job failed: {e}"))?;
            ensure_eq(&poll_resp.status(), &StatusCode::OK, "poll status")?;
            let poll_json: Value =
                serde_json::from_slice(&read_body_bytes(poll_resp.into_body()).await?)?;
            offset = poll_json["nextOffset"].as_u64().unwrap_or(offset);
            if poll_json["done"] == Value::Bool(true) {
                job_done = true;
                break;
            }
        }
        ensure(job_done, "polled job should reach terminal done=true state")?;

        // 4. Raw binary file upload inside SafePath + traversal rejection
        let upload_req = TestRequest::post()
            .uri(&format!(
                "/api/files/{app_id}/upload-raw?parentDir=/&fileName=hello.txt"
            ))
            .insert_header((header::AUTHORIZATION, auth_hdr.clone()))
            .set_payload("hello-ferrous-raw-upload")
            .to_request();
        let upload_resp = try_call_service(&app, upload_req)
            .await
            .map_err(|e| anyhow::anyhow!("raw upload failed: {e}"))?;
        ensure_eq(&upload_resp.status(), &StatusCode::OK, "raw upload status")?;
        let uploaded_path = cfg.wwwroot.join("jobs-demo.example.com").join("hello.txt");
        let saved = std::fs::read_to_string(&uploaded_path)?;
        ensure_eq(&saved, &"hello-ferrous-raw-upload".to_string(), "uploaded bytes")?;

        let bad_upload_req = TestRequest::post()
            .uri(&format!(
                "/api/files/{app_id}/upload-raw?parentDir=/&fileName=..%2Fescape.txt"
            ))
            .insert_header((header::AUTHORIZATION, auth_hdr))
            .set_payload("blocked")
            .to_request();
        let bad_upload_resp = try_call_service(&app, bad_upload_req)
            .await
            .map_err(|e| anyhow::anyhow!("traversal upload probe failed: {e}"))?;
        ensure(
            bad_upload_resp.status().is_client_error(),
            "path traversal filename must be rejected with 4xx",
        )?;

        Ok(())
    })
}

#[test]
fn pure_rust_native_panel_ui_serves_without_nodejs_dist() -> Result<()> {
    run_async(async {
        let ws = TempWorkspace::new("native-ui")?;
        let (_cfg, state, _password) = setup_test_state(&ws)?;
        let app = init_service(App::new().configure(move |cfg| configure_app(cfg, state))).await;

        for path in ["/", "/panel"] {
            let req = TestRequest::get().uri(path).to_request();
            let resp = try_call_service(&app, req)
                .await
                .map_err(|e| anyhow::anyhow!("GET {path} failed: {e}"))?;
            ensure_eq(&resp.status(), &StatusCode::OK, path)?;
            let ui_hdr = resp
                .headers()
                .get("x-ferrous-ui")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            ensure_eq(&ui_hdr, &"pure-rust-native", "x-ferrous-ui header")?;
            let html = String::from_utf8_lossy(&read_body_bytes(resp.into_body()).await?).to_string();
            ensure(
                html.contains("FerrousPanel") && html.contains("/ui/app.js"),
                "expected Pure-Rust HTML shell referencing /ui/app.js",
            )?;
            ensure(
                html.contains("pure-rust-native"),
                "expected embedded boot metadata in HTML shell",
            )?;
        }

        for (asset_path, expected_ct) in [
            ("/ui/panel.css", "text/css"),
            ("/ui/favicon.svg", "image/svg+xml"),
            ("/ui/app.js", "application/javascript"),
            ("/ui/i18n.js", "application/javascript"),
            ("/ui/views-core.js", "application/javascript"),
            ("/ui/views-infra.js", "application/javascript"),
            ("/ui/views-security.js", "application/javascript"),
        ] {
            let req = TestRequest::get().uri(asset_path).to_request();
            let resp = try_call_service(&app, req)
                .await
                .map_err(|e| anyhow::anyhow!("GET {asset_path} failed: {e}"))?;
            ensure_eq(&resp.status(), &StatusCode::OK, asset_path)?;
            let ct = resp
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            ensure(
                ct.starts_with(expected_ct),
                &format!("unexpected content-type '{ct}' for {asset_path}"),
            )?;
            let body = read_body_bytes(resp.into_body()).await?;
            ensure(!body.is_empty(), &format!("empty asset body for {asset_path}"))?;
        }

        // Default landing index.html & new site welcome page helpers generate clean bilingual HTML
        let test_wwwroot = ws.path().join("wwwroot");
        ferrous_panel::modules::default_pages::ensure_system_default_landing_pages(&test_wwwroot);
        let default_idx = test_wwwroot.join("index.html");
        ensure(
            default_idx.is_file(),
            "expected default index.html to be provisioned in wwwroot",
        )?;
        let default_html = std::fs::read_to_string(&default_idx)?;
        ensure(
            default_html.contains("FerrousPanel-Managed-Default-Index")
                && default_html.contains("{{HOST}}"),
            "expected managed marker and {{HOST}} placeholder in default landing index.html",
        )?;
        let sample_site_dir = test_wwwroot.join("demo.example.com");
        std::fs::create_dir_all(&sample_site_dir)?;
        ferrous_panel::modules::default_pages::ensure_new_site_welcome_index(
            &sample_site_dir,
            "demo.example.com",
            "Static HTML",
            false,
        );
        let site_welcome = std::fs::read_to_string(sample_site_dir.join("index.html"))?;
        ensure(
            site_welcome.contains("demo.example.com")
                && site_welcome.contains("FerrousPanel-Managed-Site-Placeholder"),
            "expected site placeholder HTML for newly created empty website",
        )?;

        // Unknown asset under /ui/* must return 404 (no HTML fallback)
        let missing = TestRequest::get().uri("/ui/does-not-exist.js").to_request();
        let missing_resp = try_call_service(&app, missing)
            .await
            .map_err(|e| anyhow::anyhow!("missing ui asset probe failed: {e}"))?;
        ensure_eq(
            &missing_resp.status(),
            &StatusCode::NOT_FOUND,
            "missing /ui/* asset must return 404",
        )?;

        Ok(())
    })
}

#[test]
fn dual_mode_custom_phpadmin_and_official_phpmyadmin_routes() -> Result<()> {
    run_async(async {
        let ws = TempWorkspace::new("dual-pma")?;
        let (_cfg, state, password) = setup_test_state(&ws)?;
        let app = init_service(App::new().configure(move |cfg| configure_app(cfg, state))).await;

        // 1a. /FPDatabase, /fpdatabase/, /FPbatase, and legacy /phpadmin/ redirect (302) to canonical /FPDatabase/ preserving query
        for (alias_uri, expected_loc) in [
            ("/FPDatabase", "/FPDatabase/"),
            ("/fpdatabase/", "/FPDatabase/"),
            ("/FPbatase?db=app_db", "/FPDatabase/?db=app_db"),
            ("/phpadmin/?db=app_db", "/FPDatabase/?db=app_db"),
        ] {
            let r_req = TestRequest::get().uri(alias_uri).to_request();
            let r_resp = try_call_service(&app, r_req)
                .await
                .map_err(|e| anyhow::anyhow!("GET {alias_uri} failed: {e}"))?;
            ensure_eq(&r_resp.status(), &StatusCode::FOUND, "FPDatabase alias redirect")?;
            let r_loc = r_resp
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            ensure_eq(&r_loc, &expected_loc, "FPDatabase alias Location")?;
        }

        // 1b. /FPDatabase/ serves Pure-Rust FPSql & Database (FerrousAdmin) with switchers to /phpmyadmin/ and /pgadmin/
        let custom_req = TestRequest::get().uri("/FPDatabase/").to_request();
        let custom_resp = try_call_service(&app, custom_req)
            .await
            .map_err(|e| anyhow::anyhow!("GET /FPDatabase/ failed: {e}"))?;
        ensure_eq(&custom_resp.status(), &StatusCode::OK, "/FPDatabase/ status")?;
        let custom_html =
            String::from_utf8_lossy(&read_body_bytes(custom_resp.into_body()).await?).to_string();
        ensure(
            custom_html.contains("FerrousAdmin")
                && custom_html.contains("FPSql &amp; Database")
                && custom_html.contains("/phpmyadmin/")
                && custom_html.contains("/pgadmin/"),
            "expected /FPDatabase/ to render FPSql & Database with switcher links to /phpmyadmin/ and /pgadmin/",
        )?;

        // 2. /phpmyadmin redirects (302) to /phpmyadmin/
        let redir_req = TestRequest::get().uri("/phpmyadmin").to_request();
        let redir_resp = try_call_service(&app, redir_req)
            .await
            .map_err(|e| anyhow::anyhow!("GET /phpmyadmin failed: {e}"))?;
        ensure_eq(&redir_resp.status(), &StatusCode::FOUND, "/phpmyadmin redirect")?;
        let loc = redir_resp
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        ensure_eq(&loc, &"/phpmyadmin/", "/phpmyadmin Location header")?;

        // 3. /phpmyadmin/ renders either Official phpMyAdmin proxy or Dual-Mode Launcher with switcher back to /FPDatabase/
        let off_req = TestRequest::get().uri("/phpmyadmin/").to_request();
        let off_resp = try_call_service(&app, off_req)
            .await
            .map_err(|e| anyhow::anyhow!("GET /phpmyadmin/ failed: {e}"))?;
        let off_status = off_resp.status();
        ensure(
            off_status.is_success() || off_status.is_redirection(),
            "expected /phpmyadmin/ to respond with 2xx or 3xx",
        )?;
        let off_html =
            String::from_utf8_lossy(&read_body_bytes(off_resp.into_body()).await?).to_string();
        if off_status == StatusCode::OK {
            ensure(
                off_html.contains("/FPDatabase/")
                    && (off_html.contains("Myphpadmin") || off_html.contains("phpMyAdmin")),
                "expected /phpmyadmin/ HTML to reference Myphpadmin and switcher to /FPDatabase/",
            )?;
            ensure(
                !off_html.contains("phpMyAdmin Chính thức"),
                "launcher must use 'Myphpadmin <Version>' naming instead of 'phpMyAdmin Chính thức'",
            )?;
        }

        // 4. Authenticated GET /api/databases/phpmyadmin/status & /api/databases/pgadmin/status + /pgadmin routes
        let login_req = TestRequest::post()
            .uri("/api/auth/login")
            .set_json(json!({
                "username": "admin_ferrous",
                "password": password,
                "rememberMe": false
            }))
            .to_request();
        let login_resp = try_call_service(&app, login_req)
            .await
            .map_err(|e| anyhow::anyhow!("login failed: {e}"))?;
        let login_body: Value =
            serde_json::from_slice(&read_body_bytes(login_resp.into_body()).await?)?;
        let token = login_body["token"]
            .as_str()
            .context("missing session token")?;

        let status_req = TestRequest::get()
            .uri("/api/databases/phpmyadmin/status")
            .insert_header((header::AUTHORIZATION, format!("Bearer {token}")))
            .to_request();
        let status_resp = try_call_service(&app, status_req)
            .await
            .map_err(|e| anyhow::anyhow!("GET /api/databases/phpmyadmin/status failed: {e}"))?;
        ensure_eq(
            &status_resp.status(),
            &StatusCode::OK,
            "phpmyadmin status HTTP code",
        )?;
        let status_json: Value =
            serde_json::from_slice(&read_body_bytes(status_resp.into_body()).await?)?;
        ensure_eq(
            &status_json["officialUrl"].as_str(),
            &Some("/phpmyadmin/"),
            "officialUrl",
        )?;
        ensure_eq(
            &status_json["customPanelUrl"].as_str(),
            &Some("/FPDatabase/"),
            "customPanelUrl",
        )?;
        ensure(
            status_json["displayName"]
                .as_str()
                .map(|s| s.starts_with("Myphpadmin "))
                .unwrap_or(false),
            "expected displayName to start with 'Myphpadmin '",
        )?;

        // 5. /pgadmin redirects (302) to /pgadmin/, /pgadmin/ renders SSO launcher/proxy, and /api/databases/pgadmin/status returns pgAdmin 4 metadata
        let pga_redir_req = TestRequest::get()
            .uri("/pgadmin")
            .insert_header((header::AUTHORIZATION, format!("Bearer {token}")))
            .to_request();
        let pga_redir_resp = try_call_service(&app, pga_redir_req)
            .await
            .map_err(|e| anyhow::anyhow!("GET /pgadmin failed: {e}"))?;
        ensure_eq(&pga_redir_resp.status(), &StatusCode::FOUND, "/pgadmin redirect")?;
        let pga_loc = pga_redir_resp
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        ensure_eq(&pga_loc, &"/pgadmin/", "/pgadmin Location header")?;

        let pga_ui_req = TestRequest::get()
            .uri("/pgadmin/")
            .insert_header((header::AUTHORIZATION, format!("Bearer {token}")))
            .to_request();
        let pga_ui_resp = try_call_service(&app, pga_ui_req)
            .await
            .map_err(|e| anyhow::anyhow!("GET /pgadmin/ failed: {e}"))?;
        ensure(
            pga_ui_resp.status().is_success() || pga_ui_resp.status().is_redirection(),
            "expected /pgadmin/ to respond with 2xx or 3xx",
        )?;
        if pga_ui_resp.status() == StatusCode::OK {
            let pga_html =
                String::from_utf8_lossy(&read_body_bytes(pga_ui_resp.into_body()).await?)
                    .to_string();
            ensure(
                pga_html.contains("pgAdmin") && pga_html.contains("/FPDatabase/"),
                "expected /pgadmin/ launcher to reference pgAdmin and /FPDatabase/",
            )?;
        }

        let pga_status_req = TestRequest::get()
            .uri("/api/databases/pgadmin/status")
            .insert_header((header::AUTHORIZATION, format!("Bearer {token}")))
            .to_request();
        let pga_status_resp = try_call_service(&app, pga_status_req)
            .await
            .map_err(|e| anyhow::anyhow!("GET /api/databases/pgadmin/status failed: {e}"))?;
        ensure_eq(
            &pga_status_resp.status(),
            &StatusCode::OK,
            "pgadmin status HTTP code",
        )?;
        let pga_json: Value =
            serde_json::from_slice(&read_body_bytes(pga_status_resp.into_body()).await?)?;
        ensure_eq(
            &pga_json["pgadminUrl"].as_str(),
            &Some("/pgadmin/"),
            "pgadminUrl",
        )?;
        ensure_eq(
            &pga_json["customPanelUrl"].as_str(),
            &Some("/FPDatabase/"),
            "pgadmin customPanelUrl",
        )?;
        ensure(
            pga_json["displayName"]
                .as_str()
                .map(|s| s.starts_with("pgAdmin"))
                .unwrap_or(false),
            "expected pgAdmin displayName to start with 'pgAdmin'",
        )?;

        // 6. Verify forward_pgadmin_http_stream strips fp_sso, coalesces multiple HTTP/2 `cookie:` headers
        //    with `; ` (preventing Gunicorn comma-joining 401 on /pgadmin/preferences/get_all),
        //    preserves multiple Set-Cookie headers, normalizes CSP frame-ancestors, and injects /FPDatabase/ badge.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let mock_port = listener.local_addr()?.port();
        let server_task = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let (mut sock, _) = listener.accept().await?;
            let mut buf = vec![0u8; 4096];
            let n = sock.read(&mut buf).await?;
            let req_str = String::from_utf8_lossy(&buf[..n]).to_string();
            let html = "<!doctype html><html><body><div id=\"root\">pgAdmin 4 v9.18 Ready</div></body></html>";
            let chunk = format!("{:x}\r\n{html}\r\n0\r\n\r\n", html.len());
            let resp = format!(
                "HTTP/1.1 200 OK\r\n\
                 Content-Type: text/html; charset=utf-8\r\n\
                 Transfer-Encoding: chunked\r\n\
                 X-Frame-Options: DENY\r\n\
                 Content-Security-Policy: default-src 'self'; frame-ancestors 'none';\r\n\
                 Set-Cookie: pga4_session=test-session-918; Path=/pgadmin; HttpOnly\r\n\
                 \r\n\
                 {chunk}"
            );
            sock.write_all(resp.as_bytes()).await?;
            sock.shutdown().await?;
            Ok::<String, std::io::Error>(req_str)
        });

        let client_stream = tokio::net::TcpStream::connect(("127.0.0.1", mock_port)).await?;
        let synth_req = TestRequest::get()
            .uri(&format!("/pgadmin/browser/?fp_sso={token}&ver=91800"))
            .insert_header(("Host", "panel.example.com:8443"))
            .insert_header(("X-Forwarded-Proto", "https"))
            .append_header(("cookie", format!("fp_admin_token={token}")))
            .append_header(("cookie", "pga4_session=test-session-918"))
            .to_http_request();
        let proxied_resp = ferrous_panel::pma_web::forward_pgadmin_http_stream(
            client_stream,
            mock_port,
            &synth_req,
            &[],
            Some(token),
        )
        .await;
        ensure_eq(&proxied_resp.status(), &StatusCode::OK, "proxied pgAdmin HTTP 200")?;

        let raw_forwarded = server_task.await??;
        ensure(
            raw_forwarded.starts_with("GET /pgadmin/browser/?ver=91800 HTTP/1.1\r\n"),
            "expected fp_sso to be stripped from forwarded pgAdmin query string",
        )?;
        ensure(
            raw_forwarded.contains("X-Script-Name: /pgadmin\r\n")
                && raw_forwarded.contains("X-Forwarded-Proto: https\r\n"),
            "expected X-Script-Name and X-Forwarded-Proto headers forwarded to Gunicorn",
        )?;
        let expected_cookie_line =
            format!("Cookie: fp_admin_token={token}; pga4_session=test-session-918\r\n");
        ensure(
            raw_forwarded.contains(&expected_cookie_line)
                && !raw_forwarded.contains("Content-Length: 0\r\n"),
            "expected split HTTP/2 cookie headers coalesced into single RFC 6265 Cookie header without Content-Length: 0 on GET",
        )?;
        let cookie_line_count = raw_forwarded
            .lines()
            .filter(|l| l.to_ascii_lowercase().starts_with("cookie:"))
            .count();
        ensure_eq(&cookie_line_count, &1usize, "single coalesced Cookie header line")?;

        let csp_hdr = proxied_resp
            .headers()
            .get("Content-Security-Policy")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        ensure(
            csp_hdr.contains("frame-ancestors 'self'"),
            "expected CSP frame-ancestors rewritten to 'self' for iframe embedding",
        )?;
        let xfo_hdr = proxied_resp
            .headers()
            .get("X-Frame-Options")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        ensure_eq(&xfo_hdr, &"SAMEORIGIN", "proxied X-Frame-Options")?;

        let cookies: Vec<String> = proxied_resp
            .headers()
            .get_all(header::SET_COOKIE)
            .filter_map(|v| v.to_str().ok().map(str::to_string))
            .collect();
        ensure(
            cookies.iter().any(|c| c.starts_with("pga4_session=test-session-918"))
                && cookies.iter().any(|c| c.starts_with("fp_pgadmin_sso=")),
            "expected both upstream pga4_session and fp_pgadmin_sso Set-Cookie headers",
        )?;

        let proxied_html =
            String::from_utf8_lossy(&read_body_bytes(proxied_resp.into_body()).await?).to_string();
        ensure(
            proxied_html.contains("pgAdmin 4 v9.18 Ready")
                && proxied_html.contains("FPSql &amp; Database (/FPDatabase/)"),
            "expected decoded chunked HTML and /FPDatabase/ quick-switch badge",
        )?;

        Ok(())
    })
}
