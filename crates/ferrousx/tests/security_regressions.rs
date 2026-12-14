#![forbid(unsafe_code)]

use ferrousx::config::{load_bundle, HostLabel, MasterConfigToml};
use ferrousx::ipc::IpcRequest;
use ferrousx::server::FerrousxServer;
use std::fs;
use std::future::Future;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

static SEQ: AtomicU64 = AtomicU64::new(1);

fn ensure(cond: bool, msg: &str) -> TestResult {
    if cond {
        Ok(())
    } else {
        Err(msg.into())
    }
}

fn ensure_eq<T: PartialEq + std::fmt::Debug>(actual: &T, expected: &T, label: &str) -> TestResult {
    if actual == expected {
        Ok(())
    } else {
        Err(format!("{label} mismatch:\nexpected: {expected:?}\nactual:   {actual:?}").into())
    }
}

fn run_async<F: Future<Output = TestResult>>(fut: F) -> TestResult {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(2)
        .build()?;
    rt.block_on(fut)
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> TestResult<Self> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "ferrousx-sec-{prefix}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&dir)?;
        Ok(Self { path: dir })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

async fn spawn_header_echo_upstream() -> TestResult<(SocketAddr, tokio::task::JoinHandle<()>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let task = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let Ok(n) = stream.read(&mut buf).await else {
                    return;
                };
                let raw_req = String::from_utf8_lossy(&buf[..n]).to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    raw_req.len(),
                    raw_req
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    Ok((addr, task))
}

async fn send_http(
    addr: SocketAddr,
    host: &str,
    path: &str,
    extra_headers: &[(&str, &str)],
) -> TestResult<(u16, String, String)> {
    let mut stream = TcpStream::connect(addr).await?;
    let mut req = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n");
    for (k, v) in extra_headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).await?;
    stream.flush().await?;

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await?;
    let text = String::from_utf8_lossy(&raw);
    let (head, body) = text
        .split_once("\r\n\r\n")
        .ok_or("malformed HTTP response")?;
    let status_line = head.lines().next().unwrap_or("");
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or("missing HTTP status code")?;
    Ok((status_code, head.to_string(), body.to_string()))
}

#[test]
fn untrusted_forwarded_headers_cannot_bypass_https_redirect_or_spoof_xff_and_httpoxy() -> TestResult
{
    run_async(async {
        let tmp = TempDir::new("untrusted-edge")?;
        let sites_dir = tmp.path().join("sites");
        let acme_dir = tmp.path().join("acme");
        let root_a = tmp.path().join("wwwroot/proxy.sec.test");
        let root_b = tmp.path().join("wwwroot/redir.sec.test");
        fs::create_dir_all(&sites_dir)?;
        fs::create_dir_all(&acme_dir)?;
        fs::create_dir_all(&root_a)?;
        fs::create_dir_all(&root_b)?;

        let (upstream_addr, upstream_task) = spawn_header_echo_upstream().await?;

        let master_path = tmp.path().join("ferrousx.toml");
        // Explicitly do NOT trust 127.0.0.1 here so the loopback client is treated as untrusted.
        fs::write(
            &master_path,
            format!(
                "worker_threads = 2\n\
                 bind_http = \"127.0.0.1:0\"\n\
                 bind_https = \"127.0.0.1:0\"\n\
                 sites_dir = \"{}\"\n\
                 acme_webroot = \"{}\"\n\
                 trusted_proxies = [\"10.9.9.9\"]\n",
                sites_dir.display(),
                acme_dir.display()
            ),
        )?;

        fs::write(
            sites_dir.join("proxy.sec.test.toml"),
            format!(
                "domain = \"proxy.sec.test\"\n\
                 root = \"{}\"\n\
                 [handler]\n\
                 kind = \"reverse_proxy\"\n\
                 upstream = \"http://{}\"\n\
                 pass_host_header = true\n\
                 forwarded_headers = true\n",
                root_a.display(),
                upstream_addr
            ),
        )?;

        fs::write(
            sites_dir.join("redir.sec.test.toml"),
            format!(
                "domain = \"redir.sec.test\"\n\
                 root = \"{}\"\n\
                 [handler]\n\
                 kind = \"redirect_https\"\n\
                 status_code = 301\n",
                root_b.display()
            ),
        )?;

        let server = FerrousxServer::start(&master_path).await?;
        let http_addr = server.http_addr();

        // 1. Untrusted X-Forwarded-Proto: https MUST NOT bypass HTTP->HTTPS redirect
        let (redir_code, redir_head, _) = send_http(
            http_addr,
            "redir.sec.test",
            "/login",
            &[("X-Forwarded-Proto", "https")],
        )
        .await?;
        ensure_eq(
            &redir_code,
            &301u16,
            "untrusted X-Forwarded-Proto must not bypass redirect",
        )?;
        ensure(
            redir_head
                .to_ascii_lowercase()
                .contains("location: https://redir.sec.test/login"),
            "redirect Location mismatch",
        )?;

        // 2. Untrusted X-Forwarded-For / X-Real-IP are overwritten with peer IP (127.0.0.1),
        //    and Proxy: header (Httpoxy) is stripped before reaching upstream.
        let (proxy_code, _, echoed_req) = send_http(
            http_addr,
            "proxy.sec.test",
            "/probe",
            &[
                ("X-Forwarded-For", "203.0.113.99"),
                ("X-Real-IP", "203.0.113.99"),
                ("X-Forwarded-Proto", "https"),
                ("Proxy", "http://evil-httpoxy.invalid:9999"),
            ],
        )
        .await?;
        ensure_eq(&proxy_code, &200u16, "proxy status")?;
        let lower_req = echoed_req.to_ascii_lowercase();
        ensure(
            !lower_req.contains("203.0.113.99"),
            &format!("untrusted XFF/X-Real-IP leaked to upstream: {echoed_req}"),
        )?;
        ensure(
            lower_req.contains("x-forwarded-for: 127.0.0.1"),
            &format!("expected peer IP overwrite in XFF: {echoed_req}"),
        )?;
        ensure(
            lower_req.contains("x-forwarded-proto: http"),
            &format!("expected untrusted X-Forwarded-Proto overwritten to http: {echoed_req}"),
        )?;
        ensure(
            !lower_req.lines().any(|l| l.starts_with("proxy:")),
            &format!("Httpoxy Proxy header was not stripped: {echoed_req}"),
        )?;

        server.shutdown().await;
        upstream_task.abort();
        Ok(())
    })
}

#[test]
fn trusted_proxy_appends_forwarded_for_and_ipc_request_redacts_token_in_debug() -> TestResult {
    let req = IpcRequest {
        action: "status".to_string(),
        payload: serde_json::json!({ "ok": true }),
        auth_token: Some("super-secret-ipc-token-value".to_string()),
    };
    let dbg = format!("{req:?}");
    ensure(
        !dbg.contains("super-secret-ipc-token-value") && dbg.contains("[REDACTED]"),
        &format!("IpcRequest Debug must redact auth_token: {dbg}"),
    )?;

    let defaults = MasterConfigToml::default();
    ensure(
        defaults.max_connections >= 64,
        "default max_connections must be positive",
    )?;
    ensure(
        HostLabel::parse("example.com").is_ok() && HostLabel::parse("bad host").is_err(),
        "HostLabel parser check",
    )?;

    run_async(async {
        let tmp = TempDir::new("trusted-edge")?;
        let sites_dir = tmp.path().join("sites");
        let acme_dir = tmp.path().join("acme");
        let root_a = tmp.path().join("wwwroot/trusted.sec.test");
        fs::create_dir_all(&sites_dir)?;
        fs::create_dir_all(&acme_dir)?;
        fs::create_dir_all(&root_a)?;

        let (upstream_addr, upstream_task) = spawn_header_echo_upstream().await?;

        let master_path = tmp.path().join("ferrousx.toml");
        fs::write(
            &master_path,
            format!(
                "worker_threads = 2\n\
                 bind_http = \"127.0.0.1:0\"\n\
                 bind_https = \"127.0.0.1:0\"\n\
                 sites_dir = \"{}\"\n\
                 acme_webroot = \"{}\"\n\
                 max_connections = 512\n\
                 tls13_only = true\n\
                 trusted_proxies = [\"127.0.0.1\"]\n",
                sites_dir.display(),
                acme_dir.display()
            ),
        )?;

        let bundle = load_bundle(&master_path)?;
        ensure_eq(&bundle.master.max_connections, &512usize, "max_connections")?;
        ensure(bundle.master.tls13_only, "tls13_only flag loaded")?;

        fs::write(
            sites_dir.join("trusted.sec.test.toml"),
            format!(
                "domain = \"trusted.sec.test\"\n\
                 root = \"{}\"\n\
                 [handler]\n\
                 kind = \"reverse_proxy\"\n\
                 upstream = \"http://{}\"\n\
                 pass_host_header = true\n\
                 forwarded_headers = true\n",
                root_a.display(),
                upstream_addr
            ),
        )?;

        let server = FerrousxServer::start(&master_path).await?;
        let (code, _, echoed_req) = send_http(
            server.http_addr(),
            "trusted.sec.test",
            "/edge",
            &[
                ("X-Forwarded-For", "198.51.100.44"),
                ("X-Real-IP", "198.51.100.44"),
                ("X-Forwarded-Proto", "https"),
            ],
        )
        .await?;
        ensure_eq(&code, &200u16, "trusted proxy status")?;
        let lower = echoed_req.to_ascii_lowercase();
        ensure(
            lower.contains("x-forwarded-for: 198.51.100.44, 127.0.0.1"),
            &format!("expected appended XFF from trusted proxy: {echoed_req}"),
        )?;
        ensure(
            lower.contains("x-forwarded-proto: https"),
            &format!("expected preserved X-Forwarded-Proto from trusted proxy: {echoed_req}"),
        )?;

        server.shutdown().await;
        upstream_task.abort();
        Ok(())
    })
}
