#![forbid(unsafe_code)]

use actix_web::body::to_bytes;
use actix_web::http::{header, StatusCode};
use actix_web::middleware::from_fn;
use actix_web::test::{init_service, try_call_service, TestRequest};
use actix_web::{web, App};
use anyhow::{bail, Context, Result};
use ferrous_panel::api::apps::validate_safe_nginx_or_ferrousx_raw;
use ferrous_panel::auth::middleware::{security_headers_middleware, SESSION_COOKIE_NAME};
use ferrous_panel::config::Config;
use ferrous_panel::configure_app;
use ferrous_panel::error::PanelError;
use ferrous_panel::modules::cpanel::{parse_allowlisted_cron_command, validate_dns_record_fields};
use ferrous_panel::modules::files::{chmod_node, create_node, download_file_bytes};
use ferrous_panel::state::AppState;
use ferrous_panel::system::cmd::{AllowedBinary, CmdOutput};
use ferrous_panel::system::paths::SafePath;
use ferrous_panel::system::validate::Domain;
use ferrous_panel::webserver::ferrousx::{FerrousxEngine, FerrousxPaths};
use ferrous_panel::webserver::nginx::{NginxEngine, NginxPaths};
use ferrous_panel::webserver::ssl::{SslManager, SslPaths};
use ferrous_panel::webserver::{
    BoxFuture, CommandExecutor, SystemCommandExecutor, WebServerManager, WebServerStore,
};
use proptest::prelude::*;
use proptest::test_runner::TestRunner;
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

fn hex_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.as_bytes() {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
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
        let dir = std::env::temp_dir().join(format!("ferrous-panel-sec-reg-{prefix}-{hex}"));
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
struct MockExecutor;

impl CommandExecutor for MockExecutor {
    fn is_binary_available(&self, bin: AllowedBinary) -> bool {
        matches!(
            bin,
            AllowedBinary::Nginx | AllowedBinary::Systemctl | AllowedBinary::Tar | AllowedBinary::Certbot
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
                    "ActiveState=active\nSubState=running\nMainPID=5151\nMemoryCurrent=16777216\n"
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
    let dyn_exec: Arc<dyn CommandExecutor> = Arc::new(MockExecutor);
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
        .context("expected initial admin password")?;
    Ok((cfg, web::Data::new(state), pw))
}

#[test]
fn forged_gateway_headers_untrusted_proxy_csrf_and_db_proxy_auth() -> Result<()> {
    run_async(async {
        let ws = TempWorkspace::new("auth-csrf")?;
        let (_cfg, state, password) = setup_test_state(&ws)?;
        let app = init_service(
            App::new()
                .wrap(from_fn(security_headers_middleware))
                .configure(move |cfg| configure_app(cfg, state)),
        )
        .await;

        let untrusted_peer: SocketAddr = "203.0.113.50:55555"
            .parse()
            .context("parse untrusted peer IP")?;

        // 1. Forged X-Actix-Gateway-Auth & spoofed XFF cannot bypass auth; ErrorEnvelope has requestId.
        let forged = TestRequest::get()
            .uri("/api/apps")
            .peer_addr(untrusted_peer)
            .insert_header(("X-Actix-Gateway-Auth", "Basic-Verified"))
            .insert_header(("X-Forwarded-For", "127.0.0.1"))
            .to_request();
        let forged_resp = try_call_service(&app, forged)
            .await
            .map_err(|e| anyhow::anyhow!("forged auth request failed: {e}"))?;
        ensure_eq(&forged_resp.status(), &StatusCode::UNAUTHORIZED, "forged auth status")?;
        let forged_body: Value = serde_json::from_slice(&read_body_bytes(forged_resp.into_body()).await?)?;
        ensure(
            forged_body["requestId"]
                .as_str()
                .is_some_and(|s| !s.is_empty()),
            "ErrorEnvelope must include non-empty requestId",
        )?;

        // 2. Unauthenticated phpMyAdmin / pgAdmin proxy endpoints & mutations must fail closed (401/403)
        for db_path in ["/phpmyadmin/index.php", "/pgadmin/browser/"] {
            let unauth_db = TestRequest::get()
                .uri(db_path)
                .peer_addr(untrusted_peer)
                .insert_header(("X-Forwarded-For", "127.0.0.1"))
                .to_request();
            let resp = try_call_service(&app, unauth_db)
                .await
                .map_err(|e| anyhow::anyhow!("db proxy GET request failed: {e}"))?;
            ensure(
                resp.status() == StatusCode::UNAUTHORIZED || resp.status() == StatusCode::FORBIDDEN,
                &format!("expected 401/403 on unauthenticated GET {db_path}, got {}", resp.status()),
            )?;
        }
        for db_path in ["/phpmyadmin/", "/pgadmin/"] {
            let unauth_post = TestRequest::post()
                .uri(db_path)
                .peer_addr(untrusted_peer)
                .insert_header(("X-Forwarded-For", "127.0.0.1"))
                .to_request();
            let resp = try_call_service(&app, unauth_post)
                .await
                .map_err(|e| anyhow::anyhow!("db proxy POST request failed: {e}"))?;
            ensure(
                resp.status() == StatusCode::UNAUTHORIZED || resp.status() == StatusCode::FORBIDDEN,
                &format!("expected 401/403 on unauthenticated POST {db_path}, got {}", resp.status()),
            )?;
        }

        // 3. Untrusted peer sending X-Forwarded-Proto: https does NOT set Secure cookie when secure_cookie == false
        let login_req = TestRequest::post()
            .uri("/api/auth/login")
            .peer_addr(untrusted_peer)
            .insert_header((header::HOST, "panel.example.com:8443"))
            .insert_header(("X-Forwarded-Proto", "https"))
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
        let set_cookie = login_resp
            .headers()
            .get(header::SET_COOKIE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        ensure(
            !set_cookie.contains("Secure"),
            &format!("untrusted X-Forwarded-Proto must not enable Secure cookie: {set_cookie}"),
        )?;

        let login_json: Value = serde_json::from_slice(&read_body_bytes(login_resp.into_body()).await?)?;
        let token = login_json["token"]
            .as_str()
            .context("missing login token")?
            .to_string();
        let csrf_token = login_json["csrfToken"]
            .as_str()
            .context("missing csrfToken")?
            .to_string();
        ensure(!csrf_token.is_empty(), "csrfToken must be populated")?;

        // 4. Untrusted peer cannot spoof X-Forwarded-Host to satisfy CSRF Origin check
        let spoofed_xfh = TestRequest::post()
            .uri("/api/jobs/cpanel/backups")
            .peer_addr(untrusted_peer)
            .insert_header((header::HOST, "panel.example.com:8443"))
            .insert_header(("X-Forwarded-Host", "evil.example"))
            .insert_header((header::ORIGIN, "https://evil.example"))
            .insert_header((header::COOKIE, format!("{SESSION_COOKIE_NAME}={token}")))
            .insert_header(("X-CSRF-Token", csrf_token.clone()))
            .set_json(json!({ "targetApp": "demo.example.com", "databaseIncluded": "" }))
            .to_request();
        let spoofed_resp = try_call_service(&app, spoofed_xfh)
            .await
            .map_err(|e| anyhow::anyhow!("spoofed XFH failed: {e}"))?;
        ensure_eq(
            &spoofed_resp.status(),
            &StatusCode::FORBIDDEN,
            "untrusted X-Forwarded-Host must not allow cross-origin POST",
        )?;

        // 5. Same-origin Cookie POST without X-CSRF-Token or with wrong X-CSRF-Token -> 403
        let no_csrf = TestRequest::post()
            .uri("/api/nginx/validate")
            .peer_addr(untrusted_peer)
            .insert_header((header::HOST, "panel.example.com:8443"))
            .insert_header((header::ORIGIN, "https://panel.example.com:8443"))
            .insert_header((header::COOKIE, format!("{SESSION_COOKIE_NAME}={token}")))
            .set_json(json!({ "domain": "demo.example", "configContent": "server_name demo.example;" }))
            .to_request();
        let no_csrf_resp = try_call_service(&app, no_csrf)
            .await
            .map_err(|e| anyhow::anyhow!("no-csrf request failed: {e}"))?;
        ensure_eq(&no_csrf_resp.status(), &StatusCode::FORBIDDEN, "missing X-CSRF-Token status")?;

        let wrong_csrf = TestRequest::post()
            .uri("/api/nginx/validate")
            .peer_addr(untrusted_peer)
            .insert_header((header::HOST, "panel.example.com:8443"))
            .insert_header((header::ORIGIN, "https://panel.example.com:8443"))
            .insert_header((header::COOKIE, format!("{SESSION_COOKIE_NAME}={token}")))
            .insert_header(("X-CSRF-Token", "0000000000000000"))
            .set_json(json!({ "domain": "demo.example", "configContent": "server_name demo.example;" }))
            .to_request();
        let wrong_csrf_resp = try_call_service(&app, wrong_csrf)
            .await
            .map_err(|e| anyhow::anyhow!("wrong-csrf request failed: {e}"))?;
        ensure_eq(&wrong_csrf_resp.status(), &StatusCode::FORBIDDEN, "wrong X-CSRF-Token status")?;

        // 6. Same-origin Cookie POST with matching X-CSRF-Token succeeds
        let ok_csrf = TestRequest::post()
            .uri("/api/nginx/validate")
            .peer_addr(untrusted_peer)
            .insert_header((header::HOST, "panel.example.com:8443"))
            .insert_header((header::ORIGIN, "https://panel.example.com:8443"))
            .insert_header((header::COOKIE, format!("{SESSION_COOKIE_NAME}={token}")))
            .insert_header(("X-CSRF-Token", csrf_token))
            .set_json(json!({ "domain": "demo.example", "configContent": "server_name demo.example;" }))
            .to_request();
        let ok_csrf_resp = try_call_service(&app, ok_csrf)
            .await
            .map_err(|e| anyhow::anyhow!("valid csrf request failed: {e}"))?;
        ensure_eq(&ok_csrf_resp.status(), &StatusCode::OK, "valid X-CSRF-Token status")?;

        Ok(())
    })
}

#[test]
fn polyglot_disabled_nginx_validation_toggles_501_cors_csp_and_app_env_confinement() -> Result<()> {
    run_async(async {
        let ws = TempWorkspace::new("endpoints")?;
        let (cfg, state, password) = setup_test_state(&ws)?;
        let app = init_service(
            App::new()
                .wrap(from_fn(security_headers_middleware))
                .configure(move |cfg_svc| configure_app(cfg_svc, state)),
        )
        .await;

        let login_resp = try_call_service(
            &app,
            TestRequest::post()
                .uri("/api/auth/login")
                .set_json(json!({
                    "username": "admin_ferrous",
                    "password": password,
                    "rememberMe": false
                }))
                .to_request(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("login error: {e}"))?;
        let login_val: Value = serde_json::from_slice(&read_body_bytes(login_resp.into_body()).await?)?;
        let bearer = format!(
            "Bearer {}",
            login_val["token"].as_str().context("missing token")?
        );

        // 1. CORS OPTIONS preflight from untrusted Origin -> 403 and NO Access-Control-Allow-Origin
        let cors_preflight = TestRequest::default()
            .method(actix_web::http::Method::OPTIONS)
            .uri("/api/apps")
            .insert_header((header::HOST, "panel.example.com:8443"))
            .insert_header((header::ORIGIN, "https://evil.example"))
            .to_request();
        let cors_resp = try_call_service(&app, cors_preflight)
            .await
            .map_err(|e| anyhow::anyhow!("cors preflight failed: {e}"))?;
        ensure_eq(&cors_resp.status(), &StatusCode::FORBIDDEN, "cross-origin OPTIONS must return 403")?;
        ensure(
            !cors_resp.headers().contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN),
            "Access-Control-Allow-Origin must not be emitted on rejected CORS preflight",
        )?;

        // 2. Frame protections & CSP differ properly between normal endpoints and /FPDatabase/
        let health_resp = try_call_service(&app, TestRequest::get().uri("/api/health").to_request())
            .await
            .map_err(|e| anyhow::anyhow!("health call failed: {e}"))?;
        ensure_eq(&health_resp.status(), &StatusCode::OK, "health status")?;
        let xfo = health_resp
            .headers()
            .get("x-frame-options")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let csp = health_resp
            .headers()
            .get("content-security-policy")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        ensure_eq(&xfo, &"DENY", "default route X-Frame-Options")?;
        ensure(
            csp.contains("frame-ancestors 'none'"),
            &format!("default CSP must forbid framing: {csp}"),
        )?;

        let fpdb_resp = try_call_service(&app, TestRequest::get().uri("/FPDatabase/").to_request())
            .await
            .map_err(|e| anyhow::anyhow!("FPDatabase call failed: {e}"))?;
        let fpdb_xfo = fpdb_resp
            .headers()
            .get("x-frame-options")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let fpdb_csp = fpdb_resp
            .headers()
            .get("content-security-policy")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        ensure_eq(&fpdb_xfo, &"SAMEORIGIN", "/FPDatabase/ X-Frame-Options")?;
        ensure(
            fpdb_csp.contains("frame-ancestors 'self'"),
            &format!("/FPDatabase/ CSP must restrict to same-origin frame: {fpdb_csp}"),
        )?;

        // 3. Polyglot unsandboxed compile returns 501 while GET /api/polyglot/toolchains & /api/edge-cloud return 200
        let toolchains = try_call_service(
            &app,
            TestRequest::get()
                .uri("/api/polyglot/toolchains")
                .insert_header((header::AUTHORIZATION, bearer.clone()))
                .to_request(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("toolchains call failed: {e}"))?;
        ensure_eq(&toolchains.status(), &StatusCode::OK, "GET /api/polyglot/toolchains")?;

        let edge_state = try_call_service(
            &app,
            TestRequest::get()
                .uri("/api/edge-cloud")
                .insert_header((header::AUTHORIZATION, bearer.clone()))
                .to_request(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("edge-cloud call failed: {e}"))?;
        ensure_eq(&edge_state.status(), &StatusCode::OK, "GET /api/edge-cloud")?;

        let poly_compile = try_call_service(
            &app,
            TestRequest::post()
                .uri("/api/polyglot/compile")
                .insert_header((header::AUTHORIZATION, bearer.clone()))
                .set_json(json!({ "targetLanguage": "Python (PyO3 / FastAPI)", "moduleName": "test_mod" }))
                .to_request(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("polyglot compile failed: {e}"))?;
        ensure_eq(
            &poly_compile.status(),
            &StatusCode::NOT_IMPLEMENTED,
            "unsandboxed polyglot compile must return 501",
        )?;

        // 4. Unimplemented WAF & UFW per-rule toggles return 501 Not Implemented
        let waf_toggle = try_call_service(
            &app,
            TestRequest::put()
                .uri("/api/security/waf/1/toggle")
                .insert_header((header::AUTHORIZATION, bearer.clone()))
                .to_request(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("waf toggle failed: {e}"))?;
        ensure_eq(&waf_toggle.status(), &StatusCode::NOT_IMPLEMENTED, "WAF toggle must return 501")?;

        let ufw_toggle = try_call_service(
            &app,
            TestRequest::put()
                .uri("/api/security/ufw/1/toggle")
                .insert_header((header::AUTHORIZATION, bearer.clone()))
                .to_request(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("ufw toggle failed: {e}"))?;
        ensure_eq(&ufw_toggle.status(), &StatusCode::NOT_IMPLEMENTED, "UFW toggle must return 501")?;

        // 5. POST /api/nginx/validate returns 200 { valid: false } on dangerous directives
        for bad_cfg in [
            "load_module modules/evil.so;",
            "lua_package_path '/tmp/?.lua';",
            "access_log /etc/shadow;",
        ] {
            let resp = try_call_service(
                &app,
                TestRequest::post()
                    .uri("/api/nginx/validate")
                    .insert_header((header::AUTHORIZATION, bearer.clone()))
                    .set_json(json!({ "domain": "demo.example", "configContent": bad_cfg }))
                    .to_request(),
            )
            .await
            .map_err(|e| anyhow::anyhow!("nginx validate failed: {e}"))?;
            ensure_eq(&resp.status(), &StatusCode::OK, "nginx validate status")?;
            let val: Value = serde_json::from_slice(&read_body_bytes(resp.into_body()).await?)?;
            ensure_eq(&val["valid"], &json!(false), &format!("unsafe config must be invalid: {bad_cfg}"))?;
        }

        // 6. App deploy + PUT /api/apps/{id}/config masks secrets in API & isolates them into 0600 EnvironmentFile
        let deploy_resp = try_call_service(
            &app,
            TestRequest::post()
                .uri("/api/apps")
                .insert_header((header::AUTHORIZATION, bearer.clone()))
                .set_json(json!({
                    "name": "secapp",
                    "framework": "Actix-Web (Rust)",
                    "domain": "secapp.example.test",
                    "execCommand": "/usr/local/bin/secapp",
                    "internalPort": 3456
                }))
                .to_request(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("deploy app failed: {e}"))?;
        ensure_eq(&deploy_resp.status(), &StatusCode::OK, "POST /api/apps status")?;
        let created_val: Value = serde_json::from_slice(&read_body_bytes(deploy_resp.into_body()).await?)?;
        let app_id = created_val["id"]
            .as_str()
            .context("missing created app id")?
            .to_string();
        let unit_name = created_val["systemdUnit"]
            .as_str()
            .context("missing systemdUnit")?
            .to_string();
        ensure(!unit_name.is_empty(), "expected non-empty systemdUnit")?;
        let unit_stem = unit_name.trim_end_matches(".service");

        let real_secret = "UltraSecret_DB_9988!";
        let update_resp = try_call_service(
            &app,
            TestRequest::put()
                .uri(&format!("/api/apps/{app_id}/config"))
                .insert_header((header::AUTHORIZATION, bearer.clone()))
                .set_json(json!({
                    "workers": 2,
                    "memoryLimitMb": 512,
                    "rateLimitRps": 100,
                    "envVars": [
                        { "key": "PUBLIC_MODE", "value": "production" },
                        { "key": "DB_PASSWORD", "value": real_secret }
                    ]
                }))
                .to_request(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("update config failed: {e}"))?;
        ensure_eq(&update_resp.status(), &StatusCode::OK, "PUT /api/apps/{id}/config status")?;
        let updated_val: Value = serde_json::from_slice(&read_body_bytes(update_resp.into_body()).await?)?;
        let masked_val = updated_val["envVars"]
            .as_array()
            .and_then(|arr| arr.iter().find(|e| e["key"] == "DB_PASSWORD"))
            .and_then(|e| e["value"].as_str())
            .unwrap_or("");
        ensure_eq(&masked_val, &"••••••••", "DB_PASSWORD must be masked in API response")?;

        // Check unit file uses EnvironmentFile=- and omits raw secret
        let unit_file = cfg.systemd_unit_dir.join(&unit_name);
        ensure(unit_file.is_file(), "systemd .service unit file must exist")?;
        let unit_raw = std::fs::read_to_string(&unit_file)?;
        ensure(
            unit_raw.contains("EnvironmentFile=-") && !unit_raw.contains(real_secret),
            "systemd .service unit must reference EnvironmentFile without plaintext secret",
        )?;

        // Check 0600 env file holds real secret even after subsequent PUT sending "••••••••" placeholder
        let env_file = cfg.data_dir.join("app-env").join(format!("{unit_stem}.env"));
        ensure(env_file.is_file(), "0600 app env file must be created")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&env_file)?.permissions().mode() & 0o777;
            ensure_eq(&mode, &0o600u32, "app env file mode must be 0600")?;
        }
        let env_raw_1 = std::fs::read_to_string(&env_file)?;
        ensure(
            env_raw_1.contains(real_secret),
            "app env file must store real secret",
        )?;

        let keep_masked_resp = try_call_service(
            &app,
            TestRequest::put()
                .uri(&format!("/api/apps/{app_id}/config"))
                .insert_header((header::AUTHORIZATION, bearer.clone()))
                .set_json(json!({
                    "workers": 3,
                    "memoryLimitMb": 512,
                    "rateLimitRps": 120,
                    "envVars": [
                        { "key": "PUBLIC_MODE", "value": "production" },
                        { "key": "DB_PASSWORD", "value": "••••••••" }
                    ]
                }))
                .to_request(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("update config placeholder failed: {e}"))?;
        ensure_eq(&keep_masked_resp.status(), &StatusCode::OK, "PUT with masked secret status")?;
        let env_raw_2 = std::fs::read_to_string(&env_file)?;
        ensure(
            env_raw_2.contains(real_secret) && !env_raw_2.contains("••••••••"),
            "updating app config with masked placeholder must preserve prior secret",
        )?;

        Ok(())
    })
}

#[test]
fn file_manager_cap_std_confinement_and_cron_dns_validators() -> Result<()> {
    let ws = TempWorkspace::new("files-cpanel")?;
    let data_dir = ws.path().join("data");
    let wwwroot = ws.path().join("wwwroot");
    std::fs::create_dir_all(&data_dir)?;
    std::fs::create_dir_all(&wwwroot)?;
    let cfg = Config::for_test(data_dir.clone(), wwwroot.clone());

    let store = ferrous_panel::modules::ModuleStore::open(&cfg.db_path())?;
    let rt = actix_web::rt::Runtime::new()?;
    let dyn_exec: Arc<dyn CommandExecutor> = Arc::new(MockExecutor);
    let acme = SafePath::under_root(ws.path(), "acme")?;
    let le_live = SafePath::under_root(ws.path(), "letsencrypt/live")?;
    let ws_store = WebServerStore::open(&cfg.db_path())?;
    let ws_mgr = WebServerManager::with_components(
        ws_store,
        NginxEngine::new(
            NginxPaths::for_dirs(
                ws.path().join("nginx/avail"),
                ws.path().join("nginx/en"),
                acme.clone(),
                le_live.clone(),
            )?,
            Arc::clone(&dyn_exec),
        ),
        FerrousxEngine::new(
            FerrousxPaths::for_dirs(
                ws.path().join("fx/fx.toml"),
                ws.path().join("fx/sites"),
                acme.clone(),
                le_live.clone(),
            )?,
            Arc::clone(&dyn_exec),
        ),
        SslManager::new(
            SslPaths::for_dirs(
                acme,
                le_live,
                PathBuf::from("/usr/local/bin/ferrous-panel"),
                ws.path().join("sys/renew.service"),
                ws.path().join("sys/renew.timer"),
            ),
            Arc::clone(&dyn_exec),
        ),
        dyn_exec,
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 18080),
    );

    let created_app = rt.block_on(ferrous_panel::modules::apps::deploy_app(
        ferrous_panel::api::contract::DeployWebsiteRequest {
            name: "filesapp".to_string(),
            framework: ferrous_panel::api::contract::WebsiteRuntimeType::StaticHtmlSpa,
            domain: "filesapp.example.test".to_string(),
            aliases: Vec::new(),
            internal_port: 0,
            working_dir: String::new(),
            run_sub_dir: String::new(),
            exec_command: String::new(),
            workers: 1,
            memory_limit_mb: 128,
            ssl_enabled: false,
            http3_quic: false,
            websocket_enabled: false,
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
            web_server_engine: None,
            system_user: None,
            cms_kind: None,
            extra_env_vars: Vec::new(),
        },
        &store,
        &cfg,
        &ws_mgr,
    ))?;

    // Confined file create, download, chmod succeed
    create_node(
        &created_app.id,
        "hello.txt",
        "/",
        "file",
        Some("0640"),
        Some("safe-content"),
        &store,
        &cfg,
    )?;
    let (fname, bytes) =
        download_file_bytes(&created_app.id, &hex_str("hello.txt"), &store, &cfg)?;
    ensure_eq(&fname, &"hello.txt".to_string(), "downloaded filename")?;
    ensure_eq(&bytes, &b"safe-content".to_vec(), "downloaded content")?;
    chmod_node(
        &created_app.id,
        &hex_str("hello.txt"),
        "0600",
        false,
        None,
        &store,
        &cfg,
    )?;

    // Path traversal & symlink escape blocked
    ensure(
        create_node(
            &created_app.id,
            "../../etc/passwd",
            "/",
            "file",
            None,
            Some("x"),
            &store,
            &cfg,
        )
        .is_err(),
        "path traversal filename must be rejected",
    )?;
    let outside_secret = ws.path().join("outside-host-secret.txt");
    std::fs::write(&outside_secret, "HOST_SECRET")?;
    #[cfg(unix)]
    {
        let link_path = Path::new(&created_app.working_dir).join("leak.txt");
        std::os::unix::fs::symlink(&outside_secret, &link_path)?;
        ensure(
            download_file_bytes(&created_app.id, &hex_str("leak.txt"), &store, &cfg).is_err(),
            "downloading symlink escaping app_root must fail",
        )?;
        ensure(
            chmod_node(&created_app.id, &hex_str("leak.txt"), "0644", false, None, &store, &cfg)
                .is_err(),
            "chmod on symlink must fail",
        )?;
    }

    // Cron validator rejects % and shell metacharacters
    for bad_cron in [
        "curl https://example.com/%s",
        "/usr/bin/certbot renew; id",
        "certbot renew | nc 127.0.0.1 4444",
        "echo `whoami`",
        "echo $(id)",
    ] {
        ensure(
            parse_allowlisted_cron_command(bad_cron).is_err(),
            &format!("cron validator must reject unsafe command: {bad_cron}"),
        )?;
    }
    ensure(
        parse_allowlisted_cron_command("certbot renew --quiet").is_ok(),
        "allowlisted certbot cron must succeed",
    )?;

    // DNS validator rejects zone directives & newlines
    ensure(
        validate_dns_record_fields("TXT", "@", "v=spf1\n$INCLUDE /etc/shadow").is_err(),
        "DNS validator must reject newline/$INCLUDE",
    )?;
    ensure(
        validate_dns_record_fields("A", "bad;host", "1.2.3.4").is_err(),
        "DNS validator must reject semicolon in host",
    )?;
    ensure(
        validate_dns_record_fields("TXT", "_dmarc", "v=DMARC1; p=reject").is_ok(),
        "valid DMARC TXT record must pass",
    )?;

    Ok(())
}

#[test]
fn property_tests_for_domain_safepath_cron_dns_and_nginx_validators() -> Result<()> {
    let mut runner = TestRunner::default();

    runner
        .run(&"[a-z0-9.\\-\\n\\r;/$`%]{0,48}", |raw| {
            let trimmed = raw.trim().to_ascii_lowercase();
            if let Ok(dom) = Domain::parse(&raw) {
                prop_assert!(!dom.as_str().contains(".."));
                prop_assert!(dom.as_str().contains('.') || dom.as_str() == "localhost");
                prop_assert!(trimmed.contains('.'));
            }
            Ok(())
        })
        .map_err(|e| anyhow::anyhow!("Domain proptest failed: {e}"))?;

    let ws = TempWorkspace::new("proptest")?;
    let root = ws.path().join("root");
    std::fs::create_dir_all(&root)?;
    runner
        .run(&"[a-z0-9_./\\\\\\0-]{0,40}", |rel| {
            if let Ok(sp) = SafePath::under_root(&root, &rel) {
                prop_assert!(sp.as_path().starts_with(&root));
            }
            Ok(())
        })
        .map_err(|e| anyhow::anyhow!("SafePath proptest failed: {e}"))?;

    runner
        .run(&"[a-zA-Z0-9 _./:%$|;`&><\\n-]{0,60}", |cmd| {
            if cmd.chars().any(|c| {
                matches!(
                    c,
                    '%' | ';' | '|' | '&' | '`' | '$' | '(' | ')' | '>' | '<' | '\n' | '\r'
                )
            }) {
                prop_assert!(parse_allowlisted_cron_command(&cmd).is_err());
            }
            Ok(())
        })
        .map_err(|e| anyhow::anyhow!("Cron proptest failed: {e}"))?;

    runner
        .run(&"[a-zA-Z0-9_.@* $\"\\\\\\n;/-]{0,40}", |val| {
            if val.chars().any(char::is_control) {
                prop_assert!(validate_dns_record_fields("TXT", "@", &val).is_err());
            }
            Ok(())
        })
        .map_err(|e| anyhow::anyhow!("DNS proptest failed: {e}"))?;

    runner
        .run(&prop_oneof![
            Just("load_module modules/x.so;".to_string()),
            Just("lua_code_cache off;".to_string()),
            Just("error_log /etc/shadow;".to_string()),
            Just("server_name safe.example.com;".to_string()),
        ], |cfg_line| {
            if cfg_line.contains("load_module")
                || cfg_line.contains("lua_")
                || cfg_line.contains("/etc/shadow")
            {
                prop_assert!(validate_safe_nginx_or_ferrousx_raw(&cfg_line).is_err());
            } else {
                prop_assert!(validate_safe_nginx_or_ferrousx_raw(&cfg_line).is_ok());
            }
            Ok(())
        })
        .map_err(|e| anyhow::anyhow!("Nginx validator proptest failed: {e}"))?;

    Ok(())
}

#[test]
fn public_internet_https_http2_origin_and_admin_ip_allowlist_enforcement() -> Result<()> {
    run_async(async {
        let ws = TempWorkspace::new("public-internet-sec")?;
        let (_cfg, shared, password) = setup_test_state(&ws)?;
        let app = init_service(
            App::new()
                .wrap(from_fn(security_headers_middleware))
                .configure(move |c| configure_app(c, shared.clone())),
        )
        .await;

        let public_client_a = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 42)), 54321);
        let public_client_b = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(198, 51, 100, 25)), 54322);
        let public_client_v6 = SocketAddr::new("2001:db8::1".parse::<IpAddr>()?, 54323);
        let loopback_client = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 54324);

        // 1. Default allowed_admin_ips ("0.0.0.0/0") permits public internet clients over HTTP/2
        //    where `:authority` is present on URI and HTTP/1.1 `Host` header is omitted.
        let h2_login = try_call_service(
            &app,
            TestRequest::post()
                .peer_addr(public_client_a)
                .uri("https://203.0.113.10:8443/api/auth/login")
                .insert_header((header::ORIGIN, "https://203.0.113.10:8443"))
                .set_json(json!({
                    "username": "admin_ferrous",
                    "password": password,
                    "rememberMe": false
                }))
                .to_request(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("h2 login failed: {e}"))?;
        ensure_eq(
            &h2_login.status(),
            &StatusCode::OK,
            "HTTP/2 :authority matching Origin must succeed without HTTP/1.1 Host header",
        )?;
        let login_body: Value = serde_json::from_slice(&read_body_bytes(h2_login.into_body()).await?)?;
        let token = login_body["token"]
            .as_str()
            .context("missing token in h2 login")?
            .to_string();
        let bearer = format!("Bearer {token}");

        // 2. Cross-origin HTTP/2 request with mismatched Origin must still be rejected with 403.
        let h2_evil = try_call_service(
            &app,
            TestRequest::post()
                .peer_addr(public_client_a)
                .uri("https://203.0.113.10:8443/api/auth/login")
                .insert_header((header::ORIGIN, "https://evil.example"))
                .set_json(json!({
                    "username": "admin_ferrous",
                    "password": password,
                    "rememberMe": false
                }))
                .to_request(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("h2 evil origin failed: {e}"))?;
        ensure_eq(
            &h2_evil.status(),
            &StatusCode::FORBIDDEN,
            "HTTP/2 mismatched Origin must return 403",
        )?;

        // 3. Updating allowedAdminIps via PUT /api/panel-admin immediately enforces IPv4/IPv6 CIDR filtering.
        let update_allowlist = try_call_service(
            &app,
            TestRequest::put()
                .peer_addr(public_client_a)
                .uri("/api/panel-admin")
                .insert_header((header::AUTHORIZATION, bearer.clone()))
                .set_json(json!({
                    "allowedAdminIps": "198.51.100.0/24, 2001:db8::/64"
                }))
                .to_request(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("update allowlist failed: {e}"))?;
        ensure_eq(
            &update_allowlist.status(),
            &StatusCode::OK,
            "PUT /api/panel-admin allowlist update",
        )?;

        // Non-allowlisted internet IP is now rejected with 403 on both /api/* and /panel.
        let blocked_api = try_call_service(
            &app,
            TestRequest::get()
                .peer_addr(public_client_a)
                .uri("/api/apps")
                .insert_header((header::AUTHORIZATION, bearer.clone()))
                .to_request(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("blocked api check failed: {e}"))?;
        ensure_eq(
            &blocked_api.status(),
            &StatusCode::FORBIDDEN,
            "non-allowlisted internet IP must be rejected on /api/apps",
        )?;

        let blocked_ui = try_call_service(
            &app,
            TestRequest::get()
                .peer_addr(public_client_a)
                .uri("/panel")
                .to_request(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("blocked ui check failed: {e}"))?;
        ensure_eq(
            &blocked_ui.status(),
            &StatusCode::FORBIDDEN,
            "non-allowlisted internet IP must be rejected on /panel",
        )?;

        // /api/health remains reachable and allowlisted IPv4 CIDR, IPv6 CIDR, and loopback still pass.
        let health_ok = try_call_service(
            &app,
            TestRequest::get()
                .peer_addr(public_client_a)
                .uri("/api/health")
                .to_request(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("health check failed: {e}"))?;
        ensure_eq(&health_ok.status(), &StatusCode::OK, "/api/health stays accessible")?;

        for (label, peer) in [
            ("allowlisted IPv4 CIDR", public_client_b),
            ("allowlisted IPv6 CIDR", public_client_v6),
            ("loopback anti-lockout", loopback_client),
        ] {
            let resp = try_call_service(
                &app,
                TestRequest::get()
                    .peer_addr(peer)
                    .uri("/api/apps")
                    .insert_header((header::AUTHORIZATION, bearer.clone()))
                    .to_request(),
            )
            .await
            .map_err(|e| anyhow::anyhow!("{label} failed: {e}"))?;
            ensure_eq(&resp.status(), &StatusCode::OK, label)?;
        }

        // 4. Verify forward_pgadmin_http_stream ignores spoofed X-Forwarded-Proto & X-Forwarded-Host
        //    from an untrusted non-loopback internet peer.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let mock_port = listener.local_addr()?.port();
        let server_task = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let (mut sock, _) = listener.accept().await?;
            let mut buf = vec![0u8; 4096];
            let n = sock.read(&mut buf).await?;
            let req_str = String::from_utf8_lossy(&buf[..n]).to_string();
            let resp = "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 2\r\n\r\nok";
            sock.write_all(resp.as_bytes()).await?;
            sock.shutdown().await?;
            Ok::<String, std::io::Error>(req_str)
        });

        let client_stream = tokio::net::TcpStream::connect(("127.0.0.1", mock_port)).await?;
        let untrusted_req = TestRequest::get()
            .peer_addr(public_client_b)
            .uri("/pgadmin/browser/")
            .insert_header(("Host", "203.0.113.10:8443"))
            .insert_header(("X-Forwarded-Proto", "https"))
            .insert_header(("X-Forwarded-Host", "evil.attacker.test"))
            .to_http_request();
        let fwd_resp = ferrous_panel::pma_web::forward_pgadmin_http_stream(
            client_stream,
            mock_port,
            &untrusted_req,
            &[],
            None,
        )
        .await;
        ensure_eq(&fwd_resp.status(), &StatusCode::OK, "pgAdmin forward status")?;
        let raw_forwarded = server_task.await??;
        ensure(
            raw_forwarded.contains("Host: 203.0.113.10:8443\r\n")
                && raw_forwarded.contains("X-Forwarded-Host: 203.0.113.10:8443\r\n")
                && raw_forwarded.contains("X-Forwarded-Proto: http\r\n")
                && !raw_forwarded.contains("evil.attacker.test"),
            &format!("pgAdmin forwarder must ignore untrusted X-Forwarded headers, got:\n{raw_forwarded}"),
        )?;

        Ok(())
    })
}

#[test]
fn openssl_ecdsa_san_certificate_loads_into_rustls_server_config() -> Result<()> {
    if !AllowedBinary::OpenSsl.is_available() {
        return Ok(());
    }
    let ws = TempWorkspace::new("ecdsa-san-tls")?;
    let cert_path = ws.path().join("fullchain.pem");
    let key_path = ws.path().join("privkey.pem");
    let status = std::process::Command::new("/usr/bin/openssl")
        .args([
            "req",
            "-x509",
            "-nodes",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-days",
            "825",
            "-sha256",
            "-subj",
            "/CN=203.0.113.10/O=FerrousPanel",
            "-addext",
            "basicConstraints=critical,CA:FALSE",
            "-addext",
            "keyUsage=critical,digitalSignature,keyEncipherment",
            "-addext",
            "extendedKeyUsage=serverAuth",
            "-addext",
            "subjectAltName=IP:203.0.113.10,IP:127.0.0.1,DNS:localhost",
            "-keyout",
        ])
        .arg(&key_path)
        .arg("-out")
        .arg(&cert_path)
        .status()
        .context("failed to execute openssl")?;
    ensure(status.success(), "openssl ECDSA SAN cert generation must succeed")?;

    use rustls::pki_types::pem::PemObject as _;
    let cert_bytes = std::fs::read(&cert_path)?;
    let key_bytes = std::fs::read(&key_path)?;
    let certs: Vec<rustls::pki_types::CertificateDer<'static>> =
        rustls::pki_types::CertificateDer::pem_slice_iter(&cert_bytes)
            .collect::<std::result::Result<Vec<_>, _>>()?;
    ensure(!certs.is_empty(), "expected at least one X.509 cert")?;
    let key = rustls::pki_types::PrivateKeyDer::from_pem_slice(&key_bytes)?;
    let _tls_cfg = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certs, key)?;
    Ok(())
}

#[test]
fn zero_node_compat_shims_and_build_command_translation() -> Result<()> {
    use ferrous_panel::modules::apps::{
        ensure_zero_node_compat_shims, translate_zero_node_build_command,
    };

    // 1. Unsafe bun path containing shell metacharacters must be rejected.
    let ws = TempWorkspace::new("zero-node-shims")?;
    let shim_dir = ws.path().join("shims");
    ensure(
        ensure_zero_node_compat_shims(&shim_dir, Path::new("/tmp/bun;id")).is_err(),
        "bun path with shell metacharacters must be rejected",
    )?;

    // 2. Install shims pointing to a tiny fake POSIX bun script that echoes received args.
    let fake_bun = ws.path().join("fake-bun");
    std::fs::write(&fake_bun, "#!/bin/sh\nprintf 'BUN_ARGS:%s\\n' \"$*\"\n")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&fake_bun, std::fs::Permissions::from_mode(0o755))?;
    }

    let created_dir = ensure_zero_node_compat_shims(&shim_dir, &fake_bun)?;
    ensure_eq(&created_dir, &shim_dir, "shim dir returned")?;
    for name in ["node", "bunx", "npm", "npx", "pnpm", "yarn"] {
        let p = shim_dir.join(name);
        ensure(p.is_file(), &format!("expected shim {name} to exist"))?;
    }

    // Verify synthetic version outputs and arg translation for package managers & node.
    let run_shim = |bin: &str, args: &[&str]| -> Result<String> {
        let out = std::process::Command::new(shim_dir.join(bin))
            .args(args)
            .output()
            .with_context(|| format!("failed to execute shim {bin}"))?;
        ensure(
            out.status.success(),
            &format!("shim {bin} {args:?} failed: {}", String::from_utf8_lossy(&out.stderr)),
        )?;
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    };

    ensure_eq(&run_shim("npm", &["--version"])?, &"10.9.0-ferrous-zero-node".to_string(), "npm --version")?;
    ensure_eq(&run_shim("pnpm", &["--version"])?, &"9.15.0-ferrous-zero-node".to_string(), "pnpm --version")?;
    ensure_eq(&run_shim("yarn", &["--version"])?, &"1.22.22-ferrous-zero-node".to_string(), "yarn --version")?;
    ensure_eq(&run_shim("npm", &["run", "build"])?, &"BUN_ARGS:--bun run build".to_string(), "npm run build shim")?;
    ensure_eq(&run_shim("npm", &["ci"])?, &"BUN_ARGS:install --frozen-lockfile --no-progress".to_string(), "npm ci shim")?;
    ensure_eq(&run_shim("npm", &["install", "lodash"])?, &"BUN_ARGS:add lodash".to_string(), "npm install pkg shim")?;
    ensure_eq(&run_shim("npx", &["vite", "build"])?, &"BUN_ARGS:--bun x vite build".to_string(), "npx shim")?;
    ensure_eq(&run_shim("pnpm", &["dlx", "tailwindcss"])?, &"BUN_ARGS:--bun x tailwindcss".to_string(), "pnpm dlx shim")?;
    ensure_eq(&run_shim("yarn", &["add", "react"])?, &"BUN_ARGS:add react".to_string(), "yarn add shim")?;
    ensure_eq(&run_shim("node", &["server.js", "--port", "3000"])?, &"BUN_ARGS:server.js --port 3000".to_string(), "node shim")?;

    // 3. Verify translate_zero_node_build_command translations.
    let (bin, args, _) = translate_zero_node_build_command("npm run build:prod")?;
    ensure_eq(&bin, &AllowedBinary::Bun, "npm run -> Bun")?;
    ensure_eq(
        &args,
        &vec!["--bun".to_string(), "run".to_string(), "build:prod".to_string()],
        "npm run args",
    )?;

    let (bin, args, _) = translate_zero_node_build_command("pnpm build")?;
    ensure_eq(&bin, &AllowedBinary::Bun, "pnpm build -> Bun")?;
    ensure_eq(
        &args,
        &vec!["--bun".to_string(), "run".to_string(), "build".to_string()],
        "pnpm build args",
    )?;

    let (bin, args, _) = translate_zero_node_build_command("yarn dlx tailwindcss -i a.css -o b.css")?;
    ensure_eq(&bin, &AllowedBinary::Bun, "yarn dlx -> Bun")?;
    ensure_eq(
        &args,
        &vec![
            "--bun".to_string(),
            "x".to_string(),
            "tailwindcss".to_string(),
            "-i".to_string(),
            "a.css".to_string(),
            "-o".to_string(),
            "b.css".to_string(),
        ],
        "yarn dlx args",
    )?;

    let (bin, args, _) = translate_zero_node_build_command("npx vite build")?;
    ensure_eq(&bin, &AllowedBinary::Bun, "npx -> Bun")?;
    ensure_eq(
        &args,
        &vec!["--bun".to_string(), "x".to_string(), "vite".to_string(), "build".to_string()],
        "npx args",
    )?;

    let (bin, args, _) = translate_zero_node_build_command("node scripts/build.js --prod")?;
    ensure_eq(&bin, &AllowedBinary::Bun, "node -> Bun")?;
    ensure_eq(
        &args,
        &vec!["scripts/build.js".to_string(), "--prod".to_string()],
        "node args",
    )?;

    let (bin, args, _) = translate_zero_node_build_command("tailwindcss -i src/in.css -o dist/out.css --minify")?;
    ensure_eq(&bin, &AllowedBinary::TailwindCli, "tailwindcss -> TailwindCli")?;
    ensure_eq(
        &args,
        &vec![
            "-i".to_string(),
            "src/in.css".to_string(),
            "-o".to_string(),
            "dist/out.css".to_string(),
            "--minify".to_string(),
        ],
        "tailwindcss args",
    )?;

    // 4. Reject shell metacharacters, empty subcommands, and non-allowlisted binaries.
    for bad in [
        "npm run build; rm -rf /",
        "bun run build && id",
        "node $(whoami).js",
        "npm run build | cat",
        "bash -c 'echo pwned'",
        "pnpm dlx",
        "npm run",
    ] {
        ensure(
            translate_zero_node_build_command(bad).is_err(),
            &format!("translate_zero_node_build_command must reject unsafe input: {bad}"),
        )?;
    }

    Ok(())
}

#[derive(Debug, Clone)]
struct RecordedBuildCall {
    bin: AllowedBinary,
    args: Vec<String>,
    envs: Vec<(String, String)>,
    cwd: Option<PathBuf>,
}

#[derive(Debug, Default)]
struct RecordingZeroNodeExecutor {
    calls: std::sync::Mutex<Vec<RecordedBuildCall>>,
}

impl RecordingZeroNodeExecutor {
    fn snapshot(&self) -> Vec<RecordedBuildCall> {
        self.calls
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    fn clear(&self) {
        if let Ok(mut g) = self.calls.lock() {
            g.clear();
        }
    }
}

impl CommandExecutor for RecordingZeroNodeExecutor {
    fn is_binary_available(&self, bin: AllowedBinary) -> bool {
        matches!(
            bin,
            AllowedBinary::Nginx
                | AllowedBinary::Systemctl
                | AllowedBinary::Bun
                | AllowedBinary::TailwindCli
                | AllowedBinary::Deno
                | AllowedBinary::Composer
                | AllowedBinary::Tar
        )
    }

    fn run<'a>(
        &'a self,
        bin: AllowedBinary,
        args: &'a [&'a str],
        _timeout: Duration,
    ) -> BoxFuture<'a, Result<CmdOutput, PanelError>> {
        let owned_args: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
        if let Ok(mut g) = self.calls.lock() {
            g.push(RecordedBuildCall {
                bin,
                args: owned_args,
                envs: Vec::new(),
                cwd: None,
            });
        }
        Box::pin(async move {
            let stdout = match bin {
                AllowedBinary::Systemctl => {
                    "ActiveState=active\nSubState=running\nMainPID=6161\nMemoryCurrent=16777216\n"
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

    fn run_with_env<'a>(
        &'a self,
        bin: AllowedBinary,
        args: &'a [&'a str],
        envs: &'a [(&'a str, &'a str)],
        cwd: Option<&'a Path>,
        _timeout: Duration,
    ) -> BoxFuture<'a, Result<CmdOutput, PanelError>> {
        let owned_args: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
        let owned_envs: Vec<(String, String)> = envs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        let owned_cwd = cwd.map(Path::to_path_buf);
        if let Ok(mut g) = self.calls.lock() {
            g.push(RecordedBuildCall {
                bin,
                args: owned_args,
                envs: owned_envs,
                cwd: owned_cwd,
            });
        }
        Box::pin(async move {
            Ok(CmdOutput {
                exit_code: Some(0),
                success: true,
                stdout: "ok".to_string(),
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

#[test]
fn zero_node_deployed_source_lifecycle_monorepo_ssr_php_vite_and_raw_ts() -> Result<()> {
    use ferrous_panel::modules::apps::ZERO_NODE_SYSTEM_SHIM_DIR;

    run_async(async {
        let ws = TempWorkspace::new("zero-node-apps-e2e")?;
        let data_dir = ws.path().join("data");
        let wwwroot = ws.path().join("wwwroot");
        std::fs::create_dir_all(&data_dir)?;
        std::fs::create_dir_all(&wwwroot)?;

        let cfg = Config::for_test(data_dir, wwwroot);
        let rec = Arc::new(RecordingZeroNodeExecutor::default());
        let dyn_exec: Arc<dyn CommandExecutor> = rec.clone();
        let acme = SafePath::under_root(ws.path(), "acme")?;
        let le_live = SafePath::under_root(ws.path(), "letsencrypt/live")?;
        let nginx_avail = ws.path().join("nginx/sites-available");
        let nginx_enabled = ws.path().join("nginx/sites-enabled");

        let nginx_paths = NginxPaths::for_dirs(
            nginx_avail.clone(),
            nginx_enabled,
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
        let ws_mgr = WebServerManager::with_components(
            ws_store,
            NginxEngine::new(nginx_paths, Arc::clone(&dyn_exec)),
            FerrousxEngine::new(fx_paths, Arc::clone(&dyn_exec)),
            SslManager::new(ssl_paths, Arc::clone(&dyn_exec)),
            dyn_exec,
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 18080),
        );

        let (state_inner, initial_pw) = AppState::init_with_webserver(cfg.clone(), ws_mgr)?;
        let password = initial_pw
            .map(|s| s.expose().to_string())
            .context("expected initial admin password")?;
        let state = web::Data::new(state_inner);
        let app = init_service(
            App::new()
                .wrap(from_fn(security_headers_middleware))
                .configure(move |sc| configure_app(sc, state)),
        )
        .await;

        let local_peer: SocketAddr = "127.0.0.1:41234".parse()?;
        let login_res = try_call_service(
            &app,
            TestRequest::post()
                .peer_addr(local_peer)
                .uri("/api/auth/login")
                .set_json(json!({
                    "username": "admin_ferrous",
                    "password": password,
                    "rememberMe": false
                }))
                .to_request(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("login failed: {e}"))?;
        ensure_eq(&login_res.status(), &StatusCode::OK, "login status")?;
        let login_json: Value = serde_json::from_slice(&read_body_bytes(login_res.into_body()).await?)?;
        let token = login_json["token"].as_str().context("missing auth token")?;
        let bearer = format!("Bearer {token}");

        // --- Scenario A: Monorepo Vite SPA with custom npm buildScript + VITE_* env var ---
        let create_spa = try_call_service(
            &app,
            TestRequest::post()
                .peer_addr(local_peer)
                .uri("/api/apps")
                .insert_header((header::AUTHORIZATION, bearer.clone()))
                .set_json(json!({
                    "name": "Vite Mono",
                    "framework": "Vite + React 19 / Vue 3 SPA",
                    "domain": "mono-spa.example.test",
                    "aliases": [],
                    "internalPort": 0,
                    "workingDir": "",
                    "runSubDir": "frontend",
                    "execCommand": "",
                    "workers": 1,
                    "memoryLimitMb": 256,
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
                    "gitBranch": "",
                    "buildScript": "npm run build:web"
                }))
                .to_request(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("create mono spa failed: {e}"))?;
        ensure_eq(&create_spa.status(), &StatusCode::OK, "create mono spa status")?;
        let spa_json: Value = serde_json::from_slice(&read_body_bytes(create_spa.into_body()).await?)?;
        let spa_id = spa_json["id"].as_str().context("spa id")?.to_string();
        let spa_dir = PathBuf::from(spa_json["workingDir"].as_str().context("spa workingDir")?);

        // Simulate user uploading monorepo source files + built output in frontend/
        let frontend_dir = spa_dir.join("frontend");
        std::fs::create_dir_all(frontend_dir.join("dist"))?;
        std::fs::write(
            frontend_dir.join("package.json"),
            r#"{"name":"mono-fe","scripts":{"build:web":"vite build"},"devDependencies":{"vite":"^6.0.0"}}"#,
        )?;
        std::fs::write(frontend_dir.join("dist/index.html"), "<!doctype html><h1>Built</h1>")?;

        // Set a VITE_* env var so we can verify it is forwarded into Zero-Node build env.
        let env_res = try_call_service(
            &app,
            TestRequest::put()
                .peer_addr(local_peer)
                .uri(&format!("/api/apps/{spa_id}/config"))
                .insert_header((header::AUTHORIZATION, bearer.clone()))
                .set_json(json!({
                    "workers": 1,
                    "memoryLimitMb": 256,
                    "rateLimitRps": 0,
                    "envVars": [
                        { "key": "VITE_API_URL", "value": "https://api.example.test" }
                    ]
                }))
                .to_request(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("set env failed: {e}"))?;
        ensure_eq(&env_res.status(), &StatusCode::OK, "set env status")?;

        // Inspect Zero-Node report
        let inspect_spa = try_call_service(
            &app,
            TestRequest::get()
                .peer_addr(local_peer)
                .uri(&format!("/api/apps/{spa_id}/zero-node"))
                .insert_header((header::AUTHORIZATION, bearer.clone()))
                .to_request(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("inspect spa failed: {e}"))?;
        ensure_eq(&inspect_spa.status(), &StatusCode::OK, "inspect spa status")?;
        let spa_report: Value = serde_json::from_slice(&read_body_bytes(inspect_spa.into_body()).await?)?;
        ensure_eq(&spa_report["hasPackageJson"], &json!(true), "spa hasPackageJson")?;
        ensure(
            spa_report["sourceDir"]
                .as_str()
                .unwrap_or("")
                .ends_with("/frontend"),
            &format!("expected sourceDir to end with /frontend, got {:?}", spa_report["sourceDir"]),
        )?;
        ensure(
            spa_report["effectiveDocRoot"]
                .as_str()
                .unwrap_or("")
                .ends_with("/frontend/dist"),
            &format!(
                "expected effectiveDocRoot to end with /frontend/dist, got {:?}",
                spa_report["effectiveDocRoot"]
            ),
        )?;

        // Trigger Zero-Node build
        rec.clear();
        let build_spa = try_call_service(
            &app,
            TestRequest::post()
                .peer_addr(local_peer)
                .uri(&format!("/api/apps/{spa_id}/zero-node/build"))
                .insert_header((header::AUTHORIZATION, bearer.clone()))
                .set_json(json!({ "autoInstallToolchain": false }))
                .to_request(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("build spa failed: {e}"))?;
        ensure_eq(&build_spa.status(), &StatusCode::OK, "build spa status")?;
        let build_spa_json: Value = serde_json::from_slice(&read_body_bytes(build_spa.into_body()).await?)?;
        ensure_eq(&build_spa_json["success"], &json!(true), "build spa success")?;

        let spa_calls = rec.snapshot();
        let bun_build_call = spa_calls
            .iter()
            .find(|c| {
                c.bin == AllowedBinary::Bun
                    && c.args == vec!["--bun", "run", "build:web"]
            })
            .context("expected translated `bun --bun run build:web` call")?;
        ensure_eq(
            &bun_build_call.cwd,
            &Some(frontend_dir.clone()),
            "bun build cwd must be monorepo frontend/",
        )?;
        ensure(
            bun_build_call
                .envs
                .iter()
                .any(|(k, v)| k == "VITE_API_URL" && v == "https://api.example.test"),
            "VITE_API_URL must be forwarded to Zero-Node build env",
        )?;
        ensure(
            bun_build_call
                .envs
                .iter()
                .any(|(k, v)| k == "BUN_INSTALL_CACHE_DIR" && !v.is_empty())
                && bun_build_call
                    .envs
                    .iter()
                    .any(|(k, v)| k == "CI" && v == "true"),
            "Zero-Node build must provide writable cache dirs and CI=true",
        )?;
        let nginx_vhost = std::fs::read_to_string(nginx_avail.join("mono-spa.example.test.conf"))?;
        ensure(
            nginx_vhost.contains("frontend/dist;"),
            &format!("vhost root must refresh to frontend/dist, got:\n{nginx_vhost}"),
        )?;

        // Reject shell injection on POST /api/apps/{id}/zero-node/build
        let bad_build = try_call_service(
            &app,
            TestRequest::post()
                .peer_addr(local_peer)
                .uri(&format!("/api/apps/{spa_id}/zero-node/build"))
                .insert_header((header::AUTHORIZATION, bearer.clone()))
                .set_json(json!({ "buildScript": "npm run build; rm -rf /" }))
                .to_request(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("bad build request failed: {e}"))?;
        ensure_eq(
            &bad_build.status(),
            &StatusCode::FORBIDDEN,
            "shell injection in buildScript must be rejected with 403",
        )?;

        // --- Scenario B: Upload-later Next.js 15 SSR app (placeholder -> uploaded standalone) ---
        let create_ssr = try_call_service(
            &app,
            TestRequest::post()
                .peer_addr(local_peer)
                .uri("/api/apps")
                .insert_header((header::AUTHORIZATION, bearer.clone()))
                .set_json(json!({
                    "name": "Next Upload",
                    "framework": "Next.js 15 (React SSR)",
                    "domain": "next-upload.example.test",
                    "aliases": [],
                    "internalPort": 3311,
                    "workingDir": "",
                    "runSubDir": "",
                    "execCommand": "",
                    "workers": 1,
                    "memoryLimitMb": 256,
                    "sslEnabled": false,
                    "http3Quic": false,
                    "websocketEnabled": true,
                    "rateLimitRps": 0,
                    "createDatabase": false,
                    "dbEngine": "",
                    "dbName": "",
                    "dbUser": "",
                    "dbPassword": "",
                    "createFtp": false,
                    "ftpUser": "",
                    "gitRepoUrl": "",
                    "gitBranch": "",
                    "buildScript": ""
                }))
                .to_request(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("create ssr failed: {e}"))?;
        ensure_eq(&create_ssr.status(), &StatusCode::OK, "create upload-later SSR app")?;
        let ssr_json: Value = serde_json::from_slice(&read_body_bytes(create_ssr.into_body()).await?)?;
        let ssr_id = ssr_json["id"].as_str().context("ssr id")?.to_string();
        let ssr_dir = PathBuf::from(ssr_json["workingDir"].as_str().context("ssr workingDir")?);
        let ssr_unit_name = ssr_json["systemdUnit"].as_str().context("ssr unit")?.to_string();
        ensure(
            ssr_dir.join("ferrous-placeholder.ts").is_file(),
            "upload-later SSR app must scaffold ferrous-placeholder.ts",
        )?;
        ensure(
            ssr_json["execCommand"]
                .as_str()
                .unwrap_or("")
                .contains("ferrous-placeholder.ts"),
            "initial SSR ExecStart should run ferrous-placeholder.ts",
        )?;

        // User uploads real Next.js standalone build & clicks Zero-Node Build
        std::fs::create_dir_all(ssr_dir.join(".next/standalone"))?;
        std::fs::write(
            ssr_dir.join("package.json"),
            r#"{"name":"next-app","scripts":{"build":"next build","start":"next start"},"dependencies":{"next":"15.0.0"}}"#,
        )?;
        std::fs::write(
            ssr_dir.join(".next/standalone/server.js"),
            "console.log('ready');",
        )?;

        let build_ssr = try_call_service(
            &app,
            TestRequest::post()
                .peer_addr(local_peer)
                .uri(&format!("/api/apps/{ssr_id}/zero-node/build"))
                .insert_header((header::AUTHORIZATION, bearer.clone()))
                .set_json(json!({ "autoInstallToolchain": false }))
                .to_request(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("build ssr failed: {e}"))?;
        ensure_eq(&build_ssr.status(), &StatusCode::OK, "build ssr status")?;
        let build_ssr_json: Value = serde_json::from_slice(&read_body_bytes(build_ssr.into_body()).await?)?;
        let updated_exec = build_ssr_json["app"]["execCommand"].as_str().unwrap_or("");
        ensure(
            updated_exec.contains(".next/standalone/server.js") && !updated_exec.contains("ferrous-placeholder.ts"),
            &format!("SSR ExecStart must switch from placeholder to standalone server.js, got: {updated_exec}"),
        )?;

        let unit_file_name = if ssr_unit_name.ends_with(".service") {
            ssr_unit_name.clone()
        } else {
            format!("{ssr_unit_name}.service")
        };
        let unit_file_path = cfg.systemd_unit_dir.join(&unit_file_name);
        let unit_file_content = std::fs::read_to_string(&unit_file_path)
            .with_context(|| format!("reading systemd unit file {}", unit_file_path.display()))?;
        ensure(
            unit_file_content.contains(ZERO_NODE_SYSTEM_SHIM_DIR)
                && unit_file_content.contains("BUN_RUNTIME_TRANSPILER_CACHE_PATH=/tmp/ferrous-bun-cache")
                && unit_file_content.contains("XDG_CACHE_HOME=/tmp/.cache"),
            &format!("systemd unit must include Zero-Node shim PATH and writable /tmp Bun cache, got:\n{unit_file_content}"),
        )?;

        // --- Scenario C: PHP / Laravel + Vite site runs Bun Zero-Node asset build ---
        let create_php = try_call_service(
            &app,
            TestRequest::post()
                .peer_addr(local_peer)
                .uri("/api/apps")
                .insert_header((header::AUTHORIZATION, bearer.clone()))
                .set_json(json!({
                    "name": "Laravel Vite",
                    "framework": "PHP 8.3-FPM",
                    "domain": "laravel-vite.example.test",
                    "aliases": [],
                    "internalPort": 0,
                    "workingDir": "",
                    "runSubDir": "public",
                    "execCommand": "",
                    "workers": 1,
                    "memoryLimitMb": 256,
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
                    "gitBranch": "",
                    "buildScript": ""
                }))
                .to_request(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("create php failed: {e}"))?;
        ensure_eq(&create_php.status(), &StatusCode::OK, "create php status")?;
        let php_json: Value = serde_json::from_slice(&read_body_bytes(create_php.into_body()).await?)?;
        let php_id = php_json["id"].as_str().context("php id")?.to_string();
        let php_dir = PathBuf::from(php_json["workingDir"].as_str().context("php workingDir")?);
        std::fs::create_dir_all(php_dir.join("public"))?;
        std::fs::write(php_dir.join("public/index.php"), "<?php echo 'ok';")?;
        std::fs::write(
            php_dir.join("package.json"),
            r#"{"name":"laravel-ui","scripts":{"build":"vite build"},"devDependencies":{"vite":"^6.0.0","laravel-vite-plugin":"^1.0.0"}}"#,
        )?;

        let inspect_php = try_call_service(
            &app,
            TestRequest::get()
                .peer_addr(local_peer)
                .uri(&format!("/api/apps/{php_id}/zero-node"))
                .insert_header((header::AUTHORIZATION, bearer.clone()))
                .to_request(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("inspect php failed: {e}"))?;
        let php_report: Value = serde_json::from_slice(&read_body_bytes(inspect_php.into_body()).await?)?;
        ensure(
            php_report["detectedStack"]
                .as_str()
                .unwrap_or("")
                .contains("PHP / Laravel + Vite"),
            &format!("expected PHP / Laravel + Vite detection, got {:?}", php_report["detectedStack"]),
        )?;

        rec.clear();
        let build_php = try_call_service(
            &app,
            TestRequest::post()
                .peer_addr(local_peer)
                .uri(&format!("/api/apps/{php_id}/zero-node/build"))
                .insert_header((header::AUTHORIZATION, bearer.clone()))
                .set_json(json!({ "autoInstallToolchain": false }))
                .to_request(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("build php failed: {e}"))?;
        ensure_eq(&build_php.status(), &StatusCode::OK, "build php status")?;
        let php_calls = rec.snapshot();
        ensure(
            php_calls
                .iter()
                .any(|c| c.bin == AllowedBinary::Bun && c.args == vec!["--bun", "run", "build"]),
            "PHP/Laravel site with package.json must execute Zero-Node Bun Vite build",
        )?;

        // --- Scenario D: Zero-package.json Static site with Tailwind CSS + raw TS/JSX ---
        let create_raw = try_call_service(
            &app,
            TestRequest::post()
                .peer_addr(local_peer)
                .uri("/api/apps")
                .insert_header((header::AUTHORIZATION, bearer.clone()))
                .set_json(json!({
                    "name": "Raw TS Tailwind",
                    "framework": "Static HTML / SPA",
                    "domain": "raw-ts.example.test",
                    "aliases": [],
                    "internalPort": 0,
                    "workingDir": "",
                    "runSubDir": "",
                    "execCommand": "",
                    "workers": 1,
                    "memoryLimitMb": 256,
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
                    "gitBranch": "",
                    "buildScript": ""
                }))
                .to_request(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("create raw site failed: {e}"))?;
        ensure_eq(&create_raw.status(), &StatusCode::OK, "create raw site status")?;
        let raw_json: Value = serde_json::from_slice(&read_body_bytes(create_raw.into_body()).await?)?;
        let raw_id = raw_json["id"].as_str().context("raw id")?.to_string();
        let raw_dir = PathBuf::from(raw_json["workingDir"].as_str().context("raw workingDir")?);
        std::fs::create_dir_all(raw_dir.join("src"))?;
        std::fs::write(raw_dir.join("src/input.css"), "@import \"tailwindcss\";\n")?;
        std::fs::write(raw_dir.join("src/main.tsx"), "console.log('zero-node-raw-ts');\n")?;

        let inspect_raw = try_call_service(
            &app,
            TestRequest::get()
                .peer_addr(local_peer)
                .uri(&format!("/api/apps/{raw_id}/zero-node"))
                .insert_header((header::AUTHORIZATION, bearer.clone()))
                .to_request(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("inspect raw failed: {e}"))?;
        let raw_report: Value = serde_json::from_slice(&read_body_bytes(inspect_raw.into_body()).await?)?;
        ensure_eq(&raw_report["hasPackageJson"], &json!(false), "raw hasPackageJson=false")?;
        ensure_eq(&raw_report["hasTailwindInput"], &json!(true), "raw hasTailwindInput=true")?;
        ensure_eq(&raw_report["hasRawTsEntry"], &json!(true), "raw hasRawTsEntry=true")?;

        rec.clear();
        let build_raw = try_call_service(
            &app,
            TestRequest::post()
                .peer_addr(local_peer)
                .uri(&format!("/api/apps/{raw_id}/zero-node/build"))
                .insert_header((header::AUTHORIZATION, bearer.clone()))
                .set_json(json!({ "autoInstallToolchain": false }))
                .to_request(),
        )
        .await
        .map_err(|e| anyhow::anyhow!("build raw failed: {e}"))?;
        ensure_eq(&build_raw.status(), &StatusCode::OK, "build raw status")?;
        let raw_calls = rec.snapshot();
        ensure(
            raw_calls.iter().any(|c| c.bin == AllowedBinary::TailwindCli),
            "zero-package.json Tailwind CSS site must invoke TailwindCli",
        )?;
        ensure(
            raw_calls
                .iter()
                .any(|c| c.bin == AllowedBinary::Bun && c.args.first().map(String::as_str) == Some("build")),
            "zero-package.json raw TS/JSX site must invoke `bun build`",
        )?;

        Ok(())
    })
}

