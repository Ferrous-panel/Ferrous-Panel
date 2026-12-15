use crate::api::contract::{
    AppStatus, DeployWebsiteRequest, EnvVar, ManagedApp, PhpVersionTag, RewritePresetType,
    WebServerEngineType, WebsiteLiveTestResult, WebsiteRuntimeType, ZeroNodeBuildRequest,
    ZeroNodeBuildResponse, ZeroNodeSourceReport,
};
use crate::config::Config;
use crate::error::PanelError;
use crate::modules::ModuleStore;
use crate::system::cmd::{validate_no_flag_injection, AllowedBinary};
use crate::system::paths::SafePath;
use crate::system::validate::{Domain, Port, ServiceName};
use crate::webserver::ssl::{
    SiteSslStatus, SslCertState, SslDnsPreflight, SslRenewalTimerStatus,
};
use crate::webserver::{
    atomic_write_file, AcmeEmail, CommandExecutor, EngineKind, FileSnapshot, PhpFpmVersion,
    SafeFilename, SiteDirectoryAuth, SiteHotlinkProtection, SiteMode, SiteRedirectRule, SiteSpec,
    UpstreamHost, UpstreamTarget, WebServerEngine, WebServerManager, WwwRootPath,
};
use chrono::Utc;
use std::collections::BTreeMap;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;

const SYSTEMD_TIMEOUT: Duration = Duration::from_secs(20);
const BUILD_TIMEOUT: Duration = Duration::from_secs(180);
pub const ZERO_NODE_SYSTEM_SHIM_DIR: &str = "/usr/local/lib/ferrous-zero-node/bin";
const ZERO_NODE_PLACEHOLDER_FILE: &str = "ferrous-placeholder.ts";

fn is_static_runtime(fw: WebsiteRuntimeType) -> bool {
    matches!(
        fw,
        WebsiteRuntimeType::StaticHtmlSpa | WebsiteRuntimeType::ViteSpa
    )
}

fn is_js_ssr_runtime(fw: WebsiteRuntimeType) -> bool {
    matches!(
        fw,
        WebsiteRuntimeType::NextJs15
            | WebsiteRuntimeType::Nuxt3
            | WebsiteRuntimeType::SvelteKit2
            | WebsiteRuntimeType::Astro5
            | WebsiteRuntimeType::RemixReactRouterV7
            | WebsiteRuntimeType::NestJs10
            | WebsiteRuntimeType::BunElysiaJs
            | WebsiteRuntimeType::Deno2
            | WebsiteRuntimeType::NodeJsNextJs
    )
}

fn is_js_or_css_runtime(fw: WebsiteRuntimeType) -> bool {
    is_static_runtime(fw) || is_js_ssr_runtime(fw) || is_php_runtime(fw)
}

fn is_rust_runtime(fw: WebsiteRuntimeType) -> bool {
    matches!(
        fw,
        WebsiteRuntimeType::ActixWebRust
            | WebsiteRuntimeType::AxumRust
            | WebsiteRuntimeType::RocketRust
    )
}

fn is_php_runtime(fw: WebsiteRuntimeType) -> bool {
    matches!(
        fw,
        WebsiteRuntimeType::Php83Fpm | WebsiteRuntimeType::PhpSymfony7
    )
}

fn is_pure_reverse_proxy(fw: WebsiteRuntimeType) -> bool {
    matches!(fw, WebsiteRuntimeType::ReverseProxy)
}

fn is_python_runtime(fw: WebsiteRuntimeType) -> bool {
    matches!(
        fw,
        WebsiteRuntimeType::PythonFastApi
            | WebsiteRuntimeType::PythonDjango5
            | WebsiteRuntimeType::PythonFlask3
    )
}

fn is_go_runtime(fw: WebsiteRuntimeType) -> bool {
    matches!(fw, WebsiteRuntimeType::GoFiber | WebsiteRuntimeType::GoGin)
}

/// Ensures binaries installed under `/root/.bun` or `/root/.deno` are mirrored to `/usr/local/bin/` (`0755`)
/// so `User=www-data` systemd services never fail with `203/EXEC (Permission denied)`.
fn sync_world_executable_runtime_bin(candidate: &str, dest_name: &str) -> String {
    if candidate.starts_with("/root/") {
        let dest = Path::new("/usr/local/bin").join(dest_name);
        if dest.is_file() {
            return dest.display().to_string();
        }
        if Path::new(candidate).is_file() && std::fs::copy(candidate, &dest).is_ok() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o755));
            }
            return dest.display().to_string();
        }
    }
    candidate.to_string()
}

fn bun_binary_path() -> String {
    let raw = AllowedBinary::Bun
        .resolved_path_str()
        .unwrap_or("/usr/local/bin/bun");
    sync_world_executable_runtime_bin(raw, "bun")
}

fn deno_binary_path() -> String {
    let raw = AllowedBinary::Deno
        .resolved_path_str()
        .unwrap_or("/usr/local/bin/deno");
    sync_world_executable_runtime_bin(raw, "deno")
}

fn resolve_zero_node_shim_dir(config: &Config) -> PathBuf {
    if config.is_production() {
        PathBuf::from(ZERO_NODE_SYSTEM_SHIM_DIR)
    } else {
        config.data_dir.join("zero-node-bin")
    }
}

fn zero_node_shims_present(shim_dir: &Path) -> bool {
    ["node", "bunx", "npm", "npx", "pnpm", "yarn"]
        .iter()
        .all(|name| shim_dir.join(name).exists())
}

/// Creates or refreshes the Zero-Node.js POSIX compatibility shims (`node`, `bunx`, `npm`, `npx`,
/// `pnpm`, `yarn` -> `bun`) inside `shim_dir` (mode `0755`), enabling any deployed website/app
/// source code, `package.json` script, or child process to execute without Node.js installed.
pub fn ensure_zero_node_compat_shims(
    shim_dir: &Path,
    bun_bin: &Path,
) -> Result<PathBuf, PanelError> {
    let bun_str = bun_bin.display().to_string();
    if bun_str.is_empty()
        || !bun_str.starts_with('/')
        || !bun_str
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '-' | '_'))
    {
        return Err(PanelError::Validation(
            "invalid bun binary path for Zero-Node compatibility shim".to_string(),
        ));
    }

    std::fs::create_dir_all(shim_dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(shim_dir, std::fs::Permissions::from_mode(0o755));
    }

    for link_name in ["node", "bunx"] {
        let dst = shim_dir.join(link_name);
        if dst.exists() || dst.symlink_metadata().is_ok() {
            let _ = std::fs::remove_file(&dst);
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(bun_bin, &dst)?;
    }

    let npx_script = format!(
        "#!/bin/sh\n# Managed by FerrousPanel Zero-Node.js\nexec \"{bun_str}\" --bun x \"$@\"\n"
    );
    atomic_write_file(&shim_dir.join("npx"), npx_script.as_bytes(), 0o755)?;

    let npm_script = format!(
        r#"#!/bin/sh
# Managed by FerrousPanel Zero-Node.js (npm -> bun)
BUN_BIN="{bun_str}"
cmd="${{1:-}}"
case "$cmd" in
  -v|--version)
    echo "10.9.0-ferrous-zero-node"
    exit 0
    ;;
  ci)
    shift
    exec "$BUN_BIN" install --frozen-lockfile --no-progress
    ;;
  install|i|add)
    shift
    if [ $# -gt 0 ] && [ "${{1#-}}" = "$1" ]; then
      exec "$BUN_BIN" add "$@"
    fi
    exec "$BUN_BIN" install --no-progress
    ;;
  run)
    shift
    exec "$BUN_BIN" --bun run "$@"
    ;;
  start)
    shift
    exec "$BUN_BIN" --bun run start "$@"
    ;;
  test)
    shift
    exec "$BUN_BIN" --bun run test "$@"
    ;;
  exec)
    shift
    exec "$BUN_BIN" --bun x "$@"
    ;;
  *)
    exec "$BUN_BIN" --bun "$@"
    ;;
esac
"#
    );
    atomic_write_file(&shim_dir.join("npm"), npm_script.as_bytes(), 0o755)?;

    let pnpm_script = format!(
        r#"#!/bin/sh
# Managed by FerrousPanel Zero-Node.js (pnpm -> bun)
BUN_BIN="{bun_str}"
cmd="${{1:-}}"
case "$cmd" in
  -v|--version)
    echo "9.15.0-ferrous-zero-node"
    exit 0
    ;;
  ""|install|i)
    [ $# -gt 0 ] && shift
    exec "$BUN_BIN" install --no-progress
    ;;
  add)
    shift
    exec "$BUN_BIN" add "$@"
    ;;
  remove|rm|uninstall)
    shift
    exec "$BUN_BIN" remove "$@"
    ;;
  dlx|exec)
    shift
    exec "$BUN_BIN" --bun x "$@"
    ;;
  run)
    shift
    exec "$BUN_BIN" --bun run "$@"
    ;;
  *)
    exec "$BUN_BIN" --bun run "$@"
    ;;
esac
"#
    );
    atomic_write_file(&shim_dir.join("pnpm"), pnpm_script.as_bytes(), 0o755)?;

    let yarn_script = format!(
        r#"#!/bin/sh
# Managed by FerrousPanel Zero-Node.js (yarn -> bun)
BUN_BIN="{bun_str}"
cmd="${{1:-}}"
case "$cmd" in
  -v|--version)
    echo "1.22.22-ferrous-zero-node"
    exit 0
    ;;
  ""|install)
    [ $# -gt 0 ] && shift
    exec "$BUN_BIN" install --no-progress
    ;;
  add)
    shift
    exec "$BUN_BIN" add "$@"
    ;;
  remove)
    shift
    exec "$BUN_BIN" remove "$@"
    ;;
  dlx|exec)
    shift
    exec "$BUN_BIN" --bun x "$@"
    ;;
  run)
    shift
    exec "$BUN_BIN" --bun run "$@"
    ;;
  *)
    exec "$BUN_BIN" --bun run "$@"
    ;;
esac
"#
    );
    atomic_write_file(&shim_dir.join("yarn"), yarn_script.as_bytes(), 0o755)?;

    Ok(shim_dir.to_path_buf())
}

#[derive(Debug, Default)]
struct PackageJsonInfo {
    scripts: BTreeMap<String, String>,
    main_entry: Option<String>,
    dep_names: Vec<String>,
}

fn parse_package_json_info(source_dir: &Path) -> Option<PackageJsonInfo> {
    let raw = std::fs::read_to_string(source_dir.join("package.json")).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let mut info = PackageJsonInfo::default();
    if let Some(obj) = val.get("scripts").and_then(|s| s.as_object()) {
        for (k, v) in obj {
            if let Some(s) = v.as_str() {
                let t = s.trim();
                if !t.is_empty() {
                    info.scripts.insert(k.clone(), t.to_string());
                }
            }
        }
    }
    if let Some(m) = val.get("main").and_then(|v| v.as_str()) {
        let t = m.trim();
        if !t.is_empty() && !t.contains("..") && !t.contains('\0') {
            info.main_entry = Some(t.to_string());
        }
    }
    for key in ["dependencies", "devDependencies"] {
        if let Some(obj) = val.get(key).and_then(|v| v.as_object()) {
            for dep in obj.keys() {
                info.dep_names.push(dep.to_ascii_lowercase());
            }
        }
    }
    Some(info)
}

fn resolve_project_source_dir(working_dir: &Path, run_sub_dir: &str) -> PathBuf {
    let trimmed = run_sub_dir
        .trim()
        .trim_start_matches('/')
        .trim_end_matches('/');
    if !trimmed.is_empty() && !trimmed.contains("..") && !trimmed.contains('\0') {
        let candidate = working_dir.join(trimmed);
        if candidate.is_dir()
            && candidate.starts_with(working_dir)
            && (candidate.join("package.json").is_file()
                || candidate.join("deno.json").is_file()
                || candidate.join("deno.jsonc").is_file()
                || candidate.join("Cargo.toml").is_file()
                || candidate.join("composer.json").is_file()
                || find_tailwind_input_output(&candidate).is_some()
                || find_raw_ts_entry(&candidate).is_some())
        {
            return candidate;
        }
    }
    working_dir.to_path_buf()
}

fn find_raw_ts_entry(source_dir: &Path) -> Option<PathBuf> {
    const CANDIDATES: &[&str] = &[
        "src/main.tsx",
        "src/main.ts",
        "src/index.tsx",
        "src/index.ts",
        "src/app.tsx",
        "src/app.ts",
        "main.tsx",
        "main.ts",
        "app.tsx",
        "app.ts",
    ];
    for rel in CANDIDATES {
        let p = source_dir.join(rel);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn detect_zero_node_stack(source_dir: &Path, framework: WebsiteRuntimeType) -> String {
    let has_composer = source_dir.join("composer.json").is_file();
    if let Some(pkg) = parse_package_json_info(source_dir) {
        let has_dep = |needle: &str| pkg.dep_names.iter().any(|d| d == needle);
        if has_composer || is_php_runtime(framework) {
            if has_dep("vite") || has_dep("laravel-vite-plugin") {
                return "PHP / Laravel + Vite (Zero-Node Bun)".to_string();
            }
            if has_dep("tailwindcss") {
                return "PHP + Tailwind CSS (Zero-Node Bun)".to_string();
            }
            return "PHP + JS/CSS Assets (Zero-Node Bun)".to_string();
        }
        if has_dep("next") || source_dir.join("next.config.mjs").is_file() || source_dir.join("next.config.ts").is_file() || source_dir.join("next.config.js").is_file() {
            return "Next.js (Zero-Node Bun SSR)".to_string();
        }
        if has_dep("nuxt") || source_dir.join("nuxt.config.ts").is_file() {
            return "Nuxt 3 (Zero-Node Bun Nitro)".to_string();
        }
        if has_dep("@sveltejs/kit") || source_dir.join("svelte.config.js").is_file() {
            return "SvelteKit 2 (Zero-Node Bun)".to_string();
        }
        if has_dep("astro") || source_dir.join("astro.config.mjs").is_file() || source_dir.join("astro.config.ts").is_file() {
            return "Astro 5 (Zero-Node Bun)".to_string();
        }
        if has_dep("@remix-run/react") || has_dep("@react-router/serve") {
            return "Remix / React Router v7 (Zero-Node Bun)".to_string();
        }
        if has_dep("@nestjs/core") || source_dir.join("nest-cli.json").is_file() {
            return "NestJS API (Zero-Node Bun)".to_string();
        }
        if has_dep("elysia") || has_dep("hono") {
            return "Bun / Elysia / Hono Native".to_string();
        }
        if has_dep("vite") || source_dir.join("vite.config.ts").is_file() || source_dir.join("vite.config.js").is_file() {
            return "Vite + React/Vue SPA (Zero-Node Bun)".to_string();
        }
        if has_dep("express") || has_dep("fastify") || has_dep("koa") {
            return "Express / Fastify API (Zero-Node Bun)".to_string();
        }
        if has_dep("react-scripts") || has_dep("webpack") || has_dep("parcel") {
            return "JS/TS Web Bundle (Zero-Node Bun)".to_string();
        }
        return "JavaScript / TypeScript (Zero-Node Bun)".to_string();
    }
    if source_dir.join("deno.json").is_file() || source_dir.join("deno.jsonc").is_file() {
        return "Deno 2 Native (Zero-Node)".to_string();
    }
    if find_tailwind_input_output(source_dir).is_some() {
        return "Tailwind CSS v4 Standalone (Rust Oxide)".to_string();
    }
    if find_raw_ts_entry(source_dir).is_some() {
        return "Raw TypeScript / JSX (Bun Native Bundler)".to_string();
    }
    if source_dir.join(ZERO_NODE_PLACEHOLDER_FILE).is_file() {
        return "Zero-Node Starter (Waiting for Source Upload)".to_string();
    }
    if is_rust_runtime(framework) || source_dir.join("Cargo.toml").is_file() {
        return "Rust Cargo Native".to_string();
    }
    if is_php_runtime(framework) || has_composer {
        return "PHP-FPM / Composer".to_string();
    }
    "Static HTML / Assets".to_string()
}

/// Validates and translates a custom build command (including `npm`/`pnpm`/`yarn`/`npx`/`node`)
/// into a strictly allowlisted Zero-Node binary + argv list (never invoked through a shell).
pub fn translate_zero_node_build_command(
    raw: &str,
) -> Result<(AllowedBinary, Vec<String>, String), PanelError> {
    let clean = validate_exec_start(raw)?;
    let tokens: Vec<String> = clean.split_whitespace().map(ToString::to_string).collect();
    let Some(first) = tokens.first() else {
        return Err(PanelError::Validation(
            "buildScript must not be empty".to_string(),
        ));
    };
    let rest: Vec<String> = tokens.iter().skip(1).cloned().collect();
    let first_name = Path::new(first)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(first.as_str());

    match first_name {
        "bun" => {
            let mut args = Vec::new();
            if matches!(rest.first().map(String::as_str), Some("run" | "x")) {
                args.push("--bun".to_string());
            }
            args.extend(rest);
            if args.is_empty() {
                args = vec!["--bun".to_string(), "run".to_string(), "build".to_string()];
            }
            let display = format!("bun {}", args.join(" "));
            Ok((AllowedBinary::Bun, args, display))
        }
        "bunx" | "npx" => {
            if rest.is_empty() {
                return Err(PanelError::Validation(
                    "npx/bunx build command requires a target tool".to_string(),
                ));
            }
            let mut args = vec!["--bun".to_string(), "x".to_string()];
            args.extend(rest);
            let display = format!("bun {}", args.join(" "));
            Ok((AllowedBinary::Bun, args, display))
        }
        "node" | "nodejs" => {
            if rest.is_empty() {
                return Err(PanelError::Validation(
                    "node build command requires a script path".to_string(),
                ));
            }
            let display = format!("bun {}", rest.join(" "));
            Ok((AllowedBinary::Bun, rest, display))
        }
        "npm" | "pnpm" | "yarn" => {
            if rest.is_empty() {
                let args = vec!["--bun".to_string(), "run".to_string(), "build".to_string()];
                let display = format!("bun {}", args.join(" "));
                return Ok((AllowedBinary::Bun, args, display));
            }
            let first_sub = rest.first().map(String::as_str).unwrap_or("build");
            let args = match first_sub {
                "install" | "i" | "ci" => vec!["install".to_string(), "--no-progress".to_string()],
                "run" => {
                    if rest.len() < 2 {
                        return Err(PanelError::Validation(
                            "npm/pnpm/yarn run requires a script name".to_string(),
                        ));
                    }
                    let mut out = vec!["--bun".to_string()];
                    out.extend(rest);
                    out
                }
                "exec" | "dlx" => {
                    if rest.len() < 2 {
                        return Err(PanelError::Validation(
                            "pnpm/yarn exec/dlx requires a target tool".to_string(),
                        ));
                    }
                    let mut out = vec!["--bun".to_string(), "x".to_string()];
                    out.extend(rest.into_iter().skip(1));
                    out
                }
                _ => {
                    let mut out = vec!["--bun".to_string(), "run".to_string()];
                    out.extend(rest);
                    out
                }
            };
            let display = format!("bun {}", args.join(" "));
            Ok((AllowedBinary::Bun, args, display))
        }
        "deno" => {
            let args = if rest.is_empty() {
                vec!["task".to_string(), "build".to_string()]
            } else {
                rest
            };
            let display = format!("deno {}", args.join(" "));
            Ok((AllowedBinary::Deno, args, display))
        }
        "tailwindcss" => {
            let display = format!("tailwindcss {}", rest.join(" "));
            Ok((AllowedBinary::TailwindCli, rest, display))
        }
        "cargo" => {
            let args = if rest.is_empty() {
                vec!["build".to_string(), "--release".to_string()]
            } else {
                rest
            };
            let display = format!("cargo {}", args.join(" "));
            Ok((AllowedBinary::Cargo, args, display))
        }
        other => Err(PanelError::Validation(format!(
            "unsupported Zero-Node build command '{other}'; use bun, npm, pnpm, yarn, npx, node, deno, tailwindcss, or cargo"
        ))),
    }
}

/// Scaffolds a lightweight Zero-Node placeholder server when an SSR JS/TS website is created
/// without Git source yet (so the user can upload their `.zip` or source files via File Manager
/// without the initial `systemctl enable --now` failing & rolling back).
fn scaffold_zero_node_placeholder_if_empty(
    working_dir: &Path,
    domain: &str,
    framework: WebsiteRuntimeType,
    internal_port: u16,
) -> Result<Option<String>, PanelError> {
    if !is_js_ssr_runtime(framework) {
        return Ok(None);
    }
    let has_existing_source = working_dir.join("package.json").is_file()
        || working_dir.join("deno.json").is_file()
        || working_dir.join("deno.jsonc").is_file()
        || working_dir.join("server.js").is_file()
        || working_dir.join("server.mjs").is_file()
        || working_dir.join("index.js").is_file()
        || working_dir.join("main.ts").is_file()
        || working_dir.join("src/index.ts").is_file()
        || working_dir.join("src/server.ts").is_file();
    if has_existing_source {
        return Ok(None);
    }

    let safe_dom = domain
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;");

    if matches!(framework, WebsiteRuntimeType::Deno2) {
        let entry = working_dir.join("main.ts");
        let code = format!(
            r#"const port = Number(Deno.env.get("PORT") || "{internal_port}");
Deno.serve({{ hostname: "127.0.0.1", port }}, () =>
  new Response(
    `<!doctype html><html lang="vi"><head><meta charset="utf-8"><title>{safe_dom} — Zero-Node.js Ready</title></head><body style="font-family:system-ui,sans-serif;background:#0f172a;color:#f8fafc;display:grid;place-items:center;min-height:100vh;margin:0"><main style="max-width:560px;padding:32px;border-radius:16px;background:#1e293b;border:1px solid #334155"><h1 style="margin:0 0 12px;color:#fb923c">{safe_dom}</h1><p style="margin:0 0 8px">Deno 2 Zero-Node.js runtime is active on 127.0.0.1:${{port}}.</p><p style="margin:0;color:#94a3b8">Upload your source code via File Manager or connect Git, then click <strong>Zero-Node Build &amp; Deploy</strong>.</p></main></body></html>`,
    {{ headers: {{ "content-type": "text/html; charset=utf-8" }} }},
  ),
);
"#
        );
        atomic_write_file(&entry, code.as_bytes(), 0o644)?;
        return Ok(Some(format!(
            "Scaffolded Zero-Node Deno placeholder ({}) — upload source code and run Zero-Node Build.",
            entry.display()
        )));
    }

    let entry = working_dir.join(ZERO_NODE_PLACEHOLDER_FILE);
    let code = format!(
        r#"const port = Number(process.env.PORT || "{internal_port}");
Bun.serve({{
  hostname: "127.0.0.1",
  port,
  fetch() {{
    return new Response(
      `<!doctype html><html lang="vi"><head><meta charset="utf-8"><title>{safe_dom} — Zero-Node.js Ready</title></head><body style="font-family:system-ui,sans-serif;background:#0f172a;color:#f8fafc;display:grid;place-items:center;min-height:100vh;margin:0"><main style="max-width:560px;padding:32px;border-radius:16px;background:#1e293b;border:1px solid #334155"><h1 style="margin:0 0 12px;color:#fb923c">{safe_dom}</h1><p style="margin:0 0 8px">FerrousPanel Zero-Node.js (Bun) runtime is active on 127.0.0.1:${{port}} — Node.js not required.</p><p style="margin:0;color:#94a3b8">Upload your website/app source code in File Manager or connect Git, then click <strong>Zero-Node Build &amp; Deploy</strong>.</p></main></body></html>`,
      {{ headers: {{ "content-type": "text/html; charset=utf-8" }} }},
    );
  }},
}});
"#
    );
    atomic_write_file(&entry, code.as_bytes(), 0o644)?;
    Ok(Some(format!(
        "Scaffolded Zero-Node Bun starter ({}) so systemd & SSL start immediately — upload real source code and run Zero-Node Build.",
        entry.display()
    )))
}

/// Detects the compiled release binary inside `<working_dir>/target/release/` from `Cargo.toml`.
fn detect_rust_release_binary(working_dir: &Path) -> Option<PathBuf> {
    let cargo_toml = std::fs::read_to_string(working_dir.join("Cargo.toml")).ok()?;
    let mut in_pkg = false;
    let mut in_bin = false;
    let mut bin_names: Vec<String> = Vec::new();
    let mut pkg_name: Option<String> = None;

    for raw_line in cargo_toml.lines() {
        let line = raw_line.trim();
        if line.starts_with("[[bin]]") {
            in_bin = true;
            in_pkg = false;
            continue;
        }
        if line.starts_with("[package]") {
            in_pkg = true;
            in_bin = false;
            continue;
        }
        if line.starts_with('[') {
            in_pkg = false;
            in_bin = false;
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            if k.trim() == "name" {
                let cleaned = v
                    .split('#')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .trim_matches('"')
                    .trim_matches('\'')
                    .trim();
                if !cleaned.is_empty() {
                    if in_bin {
                        bin_names.push(cleaned.to_string());
                    } else if in_pkg && pkg_name.is_none() {
                        pkg_name = Some(cleaned.to_string());
                    }
                }
            }
        }
    }

    if let Some(pkg) = pkg_name {
        bin_names.push(pkg);
    }

    for name in bin_names {
        let candidate = working_dir.join("target/release").join(&name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Automatically normalizes framework execution commands:
/// - Converts legacy `node`/`npm`/`pnpm`/`yarn`/`npx`/`tsx`/`ts-node`/`nodemon` commands
///   (or empty/placeholder JS exec commands) into Zero-Node.js native `bun --bun` / `deno` commands.
/// - Auto-resolves compiled `target/release/<bin>` binaries for Rust, `.venv` / Python commands, and Go binaries.
fn normalize_zero_node_exec_command(
    framework: WebsiteRuntimeType,
    raw_exec: &str,
    working_dir: &Path,
    internal_port: u16,
) -> (String, Option<String>) {
    let trimmed = raw_exec.trim();
    let dir_str = working_dir.display();

    if is_rust_runtime(framework) {
        if let Some(detected_bin) = detect_rust_release_binary(working_dir) {
            let bin_str = detected_bin.display().to_string();
            let first_token = trimmed.split_whitespace().next().unwrap_or("");
            let needs_override = trimmed.is_empty()
                || first_token == "/usr/bin/env"
                || (!first_token.is_empty() && !Path::new(first_token).is_file());
            if needs_override {
                return (
                    bin_str.clone(),
                    Some(format!(
                        "Rust release binary auto-detected after Cargo build -> {bin_str}"
                    )),
                );
            }
        }
        return (trimmed.to_string(), None);
    }

    if is_python_runtime(framework) && (trimmed.is_empty() || trimmed == "/usr/bin/env") {
        let venv_py = working_dir.join(".venv/bin/python3");
        let py_bin = if venv_py.is_file() {
            venv_py.display().to_string()
        } else {
            "/usr/bin/python3".to_string()
        };
        let venv_uvicorn = working_dir.join(".venv/bin/uvicorn");
        let cmd = if working_dir.join("manage.py").is_file() {
            format!("{py_bin} {dir_str}/manage.py runserver 127.0.0.1:{internal_port} --noreload")
        } else if venv_uvicorn.is_file() && working_dir.join("main.py").is_file() {
            format!(
                "{} main:app --host 127.0.0.1 --port {internal_port}",
                venv_uvicorn.display()
            )
        } else if venv_uvicorn.is_file() && working_dir.join("app.py").is_file() {
            format!(
                "{} app:app --host 127.0.0.1 --port {internal_port}",
                venv_uvicorn.display()
            )
        } else if working_dir.join("main.py").is_file() {
            format!("{py_bin} {dir_str}/main.py")
        } else if working_dir.join("app.py").is_file() {
            format!("{py_bin} {dir_str}/app.py")
        } else {
            format!("{py_bin} -m http.server {internal_port} --bind 127.0.0.1")
        };
        return (
            cmd.clone(),
            Some(format!("Python runtime command auto-configured: {cmd}")),
        );
    }

    if is_go_runtime(framework) && (trimmed.is_empty() || trimmed == "/usr/bin/env") {
        for cand in ["app", "server", "main"] {
            let bin_path = working_dir.join(cand);
            if bin_path.is_file() {
                let s = bin_path.display().to_string();
                return (
                    s.clone(),
                    Some(format!("Go compiled binary auto-detected -> {s}")),
                );
            }
        }
        if working_dir.join("go.mod").is_file() || working_dir.join("main.go").is_file() {
            if let Some(go_bin) = AllowedBinary::Go.resolved_path_str() {
                let cmd = format!("{go_bin} run .");
                return (cmd.clone(), Some(format!("Go module start command: {cmd}")));
            }
        }
        return (trimmed.to_string(), None);
    }

    if !is_js_ssr_runtime(framework) {
        return (trimmed.to_string(), None);
    }

    let bun = bun_binary_path();
    let deno = deno_binary_path();
    let is_placeholder_exec = trimmed.contains(ZERO_NODE_PLACEHOLDER_FILE);
    let has_real_source = working_dir.join("package.json").is_file()
        || working_dir.join(".next/standalone/server.js").is_file()
        || working_dir.join(".output/server/index.mjs").is_file()
        || working_dir.join("build/index.js").is_file()
        || working_dir.join("dist/server/entry.mjs").is_file()
        || working_dir.join("dist/main.js").is_file()
        || working_dir.join("dist/index.js").is_file()
        || working_dir.join("server.mjs").is_file()
        || working_dir.join("server.js").is_file()
        || working_dir.join("index.js").is_file()
        || working_dir.join("src/index.ts").is_file()
        || working_dir.join("deno.json").is_file()
        || working_dir.join("deno.jsonc").is_file();

    if trimmed.is_empty()
        || trimmed == "/usr/bin/env"
        || (is_placeholder_exec && has_real_source)
    {
        let pkg_info = parse_package_json_info(working_dir);
        let has_start = pkg_info
            .as_ref()
            .is_some_and(|p| p.scripts.contains_key("start"));
        let has_preview = pkg_info
            .as_ref()
            .is_some_and(|p| p.scripts.contains_key("preview"));
        let pkg_main_file = pkg_info
            .as_ref()
            .and_then(|p| p.main_entry.as_deref())
            .map(|m| working_dir.join(m))
            .filter(|p| p.is_file() && p.starts_with(working_dir));

        let default_cmd = match framework {
            WebsiteRuntimeType::NextJs15 | WebsiteRuntimeType::NodeJsNextJs => {
                if working_dir.join(".next/standalone/server.js").is_file() {
                    format!("{bun} {dir_str}/.next/standalone/server.js")
                } else if has_start {
                    format!("{bun} --bun run start")
                } else if working_dir.join("server.mjs").is_file() {
                    format!("{bun} {dir_str}/server.mjs")
                } else if working_dir.join("server.js").is_file() {
                    format!("{bun} {dir_str}/server.js")
                } else if let Some(ref main_f) = pkg_main_file {
                    format!("{bun} {}", main_f.display())
                } else if working_dir.join(ZERO_NODE_PLACEHOLDER_FILE).is_file() {
                    format!("{bun} run {dir_str}/{ZERO_NODE_PLACEHOLDER_FILE}")
                } else {
                    format!("{bun} --bun run start")
                }
            }
            WebsiteRuntimeType::Nuxt3 => {
                if working_dir.join(".output/server/index.mjs").is_file() {
                    format!("{bun} {dir_str}/.output/server/index.mjs")
                } else if has_start {
                    format!("{bun} --bun run start")
                } else if working_dir.join(ZERO_NODE_PLACEHOLDER_FILE).is_file() {
                    format!("{bun} run {dir_str}/{ZERO_NODE_PLACEHOLDER_FILE}")
                } else {
                    format!("{bun} {dir_str}/.output/server/index.mjs")
                }
            }
            WebsiteRuntimeType::SvelteKit2 => {
                if working_dir.join("build/index.js").is_file() {
                    format!("{bun} {dir_str}/build/index.js")
                } else if has_start {
                    format!("{bun} --bun run start")
                } else if working_dir.join(ZERO_NODE_PLACEHOLDER_FILE).is_file() {
                    format!("{bun} run {dir_str}/{ZERO_NODE_PLACEHOLDER_FILE}")
                } else {
                    format!("{bun} {dir_str}/build/index.js")
                }
            }
            WebsiteRuntimeType::Astro5 => {
                if working_dir.join("dist/server/entry.mjs").is_file() {
                    format!("{bun} {dir_str}/dist/server/entry.mjs")
                } else if has_start {
                    format!("{bun} --bun run start")
                } else if has_preview {
                    format!("{bun} --bun run preview -- --host 127.0.0.1 --port {internal_port}")
                } else if working_dir.join(ZERO_NODE_PLACEHOLDER_FILE).is_file() {
                    format!("{bun} run {dir_str}/{ZERO_NODE_PLACEHOLDER_FILE}")
                } else {
                    format!("{bun} {dir_str}/dist/server/entry.mjs")
                }
            }
            WebsiteRuntimeType::RemixReactRouterV7 => {
                if working_dir.join("build/server/index.js").is_file() {
                    format!("{bun} --bun x react-router-serve {dir_str}/build/server/index.js")
                } else if has_start {
                    format!("{bun} --bun run start")
                } else if working_dir.join(ZERO_NODE_PLACEHOLDER_FILE).is_file() {
                    format!("{bun} run {dir_str}/{ZERO_NODE_PLACEHOLDER_FILE}")
                } else {
                    format!("{bun} --bun run start")
                }
            }
            WebsiteRuntimeType::NestJs10 => {
                if working_dir.join("dist/main.js").is_file() {
                    format!("{bun} {dir_str}/dist/main.js")
                } else if working_dir.join("dist/src/main.js").is_file() {
                    format!("{bun} {dir_str}/dist/src/main.js")
                } else if working_dir.join("dist/index.js").is_file() {
                    format!("{bun} {dir_str}/dist/index.js")
                } else if has_start {
                    format!("{bun} --bun run start")
                } else if let Some(ref main_f) = pkg_main_file {
                    format!("{bun} {}", main_f.display())
                } else if working_dir.join(ZERO_NODE_PLACEHOLDER_FILE).is_file() {
                    format!("{bun} run {dir_str}/{ZERO_NODE_PLACEHOLDER_FILE}")
                } else {
                    format!("{bun} --bun run start")
                }
            }
            WebsiteRuntimeType::BunElysiaJs => {
                if working_dir.join("src/index.ts").is_file() {
                    format!("{bun} run {dir_str}/src/index.ts")
                } else if working_dir.join("src/server.ts").is_file() {
                    format!("{bun} run {dir_str}/src/server.ts")
                } else if working_dir.join("dist/index.js").is_file() {
                    format!("{bun} {dir_str}/dist/index.js")
                } else if working_dir.join("server.js").is_file() {
                    format!("{bun} {dir_str}/server.js")
                } else if has_start {
                    format!("{bun} --bun run start")
                } else if let Some(ref main_f) = pkg_main_file {
                    format!("{bun} {}", main_f.display())
                } else if working_dir.join(ZERO_NODE_PLACEHOLDER_FILE).is_file() {
                    format!("{bun} run {dir_str}/{ZERO_NODE_PLACEHOLDER_FILE}")
                } else {
                    format!("{bun} run {dir_str}/src/index.ts")
                }
            }
            WebsiteRuntimeType::Deno2 => {
                format!("{deno} run --allow-net --allow-env --allow-read {dir_str}/main.ts")
            }
            _ => format!("{bun} --bun run start"),
        };
        return (
            default_cmd.clone(),
            Some(format!(
                "Zero-Node.js runtime configured automatically: {default_cmd}"
            )),
        );
    }

    let mut parts = trimmed.split_whitespace();
    let first = parts.next().unwrap_or("");
    let rest: Vec<&str> = parts.collect();
    let first_name = Path::new(first)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(first);

    match first_name {
        "node" | "nodejs" | "tsx" | "ts-node" | "nodemon" => {
            let rewritten = if rest.is_empty() {
                format!("{bun} --bun run start")
            } else {
                format!("{bun} {}", rest.join(" "))
            };
            (
                rewritten.clone(),
                Some(format!(
                    "Zero-Node.js mode: translated {first_name} command -> {rewritten}"
                )),
            )
        }
        "npm" | "pnpm" | "yarn" => {
            let rewritten = if rest.is_empty() || rest.first().copied() == Some("start") {
                format!("{bun} --bun run start")
            } else if rest.first().copied() == Some("run") {
                format!("{bun} --bun {}", rest.join(" "))
            } else if matches!(rest.first().copied(), Some("exec" | "dlx")) {
                format!("{bun} --bun x {}", rest.iter().skip(1).copied().collect::<Vec<_>>().join(" "))
            } else {
                format!("{bun} --bun run {}", rest.join(" "))
            };
            (
                rewritten.clone(),
                Some(format!(
                    "Zero-Node.js mode: translated {first_name} command -> {rewritten}"
                )),
            )
        }
        "npx" | "bunx" => {
            let rewritten = if rest.is_empty() {
                format!("{bun} --bun run start")
            } else {
                format!("{bun} --bun x {}", rest.join(" "))
            };
            (
                rewritten.clone(),
                Some(format!(
                    "Zero-Node.js mode: translated {first_name} command -> {rewritten}"
                )),
            )
        }
        "bun" => {
            let rewritten = if rest.is_empty() {
                format!("{bun} --bun run start")
            } else if matches!(rest.first().copied(), Some("run" | "x")) {
                format!("{bun} --bun {}", rest.join(" "))
            } else {
                format!("{bun} {}", rest.join(" "))
            };
            (rewritten, None)
        }
        "deno" => (
            if rest.is_empty() {
                format!("{deno} run --allow-net --allow-env --allow-read main.ts")
            } else {
                format!("{deno} {}", rest.join(" "))
            },
            None,
        ),
        _ => (trimmed.to_string(), None),
    }
}

fn ensure_default_js_envs(
    framework: WebsiteRuntimeType,
    internal_port: u16,
    envs: &mut Vec<(String, String)>,
) {
    if is_static_runtime(framework) || is_php_runtime(framework) || is_pure_reverse_proxy(framework)
    {
        return;
    }
    let port_str = internal_port.to_string();
    if is_js_ssr_runtime(framework) {
        let defaults = [
            ("PORT", port_str.as_str()),
            ("HOST", "127.0.0.1"),
            ("HOSTNAME", "127.0.0.1"),
            ("NITRO_PORT", port_str.as_str()),
            ("NITRO_HOST", "127.0.0.1"),
            ("NODE_ENV", "production"),
            ("NEXT_TELEMETRY_DISABLED", "1"),
        ];
        for (k, v) in defaults {
            if !envs.iter().any(|(ek, _)| ek == k) {
                envs.push((k.to_string(), v.to_string()));
            }
        }
    } else if is_rust_runtime(framework) {
        let defaults = [
            ("PORT", port_str.as_str()),
            ("HOST", "127.0.0.1"),
            ("ROCKET_PORT", port_str.as_str()),
            ("ROCKET_ADDRESS", "127.0.0.1"),
            ("RUST_LOG", "info"),
        ];
        for (k, v) in defaults {
            if !envs.iter().any(|(ek, _)| ek == k) {
                envs.push((k.to_string(), v.to_string()));
            }
        }
    } else {
        let url_val = format!("http://127.0.0.1:{port_str}");
        let defaults = [
            ("PORT", port_str.as_str()),
            ("HOST", "127.0.0.1"),
            ("ASPNETCORE_URLS", url_val.as_str()),
        ];
        for (k, v) in defaults {
            if !envs.iter().any(|(ek, _)| ek == k) {
                envs.push((k.to_string(), v.to_string()));
            }
        }
    }
}

/// Resolves the effective static output directory (e.g. `dist/`, `build/`, `out/`, `.output/public`)
/// inside `working_dir` (or monorepo `run_sub_dir`) for zero-Node.js JS/CSS frameworks served
/// directly by FerrousX/Nginx.
fn resolve_effective_doc_root(
    working_dir: &Path,
    run_sub_dir: &str,
    framework: WebsiteRuntimeType,
) -> PathBuf {
    let trimmed = run_sub_dir.trim().trim_start_matches('/').trim_end_matches('/');
    if !trimmed.is_empty()
        && !trimmed.contains("..")
        && !trimmed.contains('\0')
        && (is_static_runtime(framework) || is_php_runtime(framework))
    {
        let explicit = working_dir.join(trimmed);
        if explicit.is_dir() && explicit.starts_with(working_dir) {
            if is_static_runtime(framework) {
                for candidate in ["dist", "build", "out", ".output/public", "public"] {
                    let nested = explicit.join(candidate);
                    if nested.is_dir() && nested.join("index.html").is_file() {
                        return nested;
                    }
                }
            }
            if is_php_runtime(framework) || explicit.join("index.html").is_file() {
                return explicit;
            }
        }
    }

    if is_static_runtime(framework) {
        for candidate in ["dist", "build", "out", ".output/public", "public"] {
            let sub = working_dir.join(candidate);
            if sub.is_dir() && sub.join("index.html").is_file() {
                return sub;
            }
        }
    }

    working_dir.to_path_buf()
}

fn package_json_has_script(working_dir: &Path, script_name: &str) -> bool {
    parse_package_json_info(working_dir)
        .is_some_and(|info| info.scripts.contains_key(script_name))
}

fn find_tailwind_input_output(working_dir: &Path) -> Option<(PathBuf, PathBuf)> {
    const INPUT_CANDIDATES: &[(&str, &str)] = &[
        ("src/input.css", "dist/output.css"),
        ("input.css", "output.css"),
        ("styles/input.css", "styles/output.css"),
        ("assets/input.css", "assets/output.css"),
        ("src/styles.css", "dist/styles.css"),
        ("resources/css/app.css", "public/css/app.css"),
    ];
    for (inp, out) in INPUT_CANDIDATES {
        let inp_path = working_dir.join(inp);
        if inp_path.is_file() {
            let out_path = working_dir.join(out);
            return Some((inp_path, out_path));
        }
    }
    None
}

#[derive(Debug)]
struct ZeroNodeBuildOutcome {
    logs: Vec<String>,
    succeeded: bool,
    ran_steps: usize,
    source_dir: PathBuf,
    detected_stack: String,
}

fn prepare_zero_node_build_env(
    config: &Config,
    node_env: &str,
    app_env_vars: &[(String, String)],
    shim_dir: Option<&Path>,
) -> Vec<(String, String)> {
    let build_home = if config.is_production() {
        PathBuf::from("/tmp/ferrous-zero-node-home")
    } else {
        config.data_dir.join("zero-node-home")
    };
    let cache_dir = build_home.join(".cache");
    let bun_cache = build_home.join(".bun-cache");
    let _ = std::fs::create_dir_all(&cache_dir);
    let _ = std::fs::create_dir_all(&bun_cache);

    let path_val = match shim_dir {
        Some(dir) => format!("{}:/usr/local/bin:/usr/bin:/bin", dir.display()),
        None => "/usr/local/bin:/usr/bin:/bin".to_string(),
    };

    let mut envs: Vec<(String, String)> = vec![
        ("PATH".to_string(), path_val),
        ("HOME".to_string(), build_home.display().to_string()),
        ("TMPDIR".to_string(), "/tmp".to_string()),
        ("XDG_CACHE_HOME".to_string(), cache_dir.display().to_string()),
        ("BUN_INSTALL_CACHE_DIR".to_string(), bun_cache.display().to_string()),
        ("CI".to_string(), "true".to_string()),
        ("NODE_ENV".to_string(), node_env.to_string()),
        ("NEXT_TELEMETRY_DISABLED".to_string(), "1".to_string()),
        ("ASTRO_TELEMETRY_DISABLED".to_string(), "1".to_string()),
    ];

    for (k, v) in app_env_vars {
        let upper = k.to_ascii_uppercase();
        if matches!(
            upper.as_str(),
            "PATH" | "HOME" | "TMPDIR" | "NODE_ENV" | "LD_PRELOAD" | "LD_LIBRARY_PATH"
        ) {
            continue;
        }
        if !envs.iter().any(|(ek, _)| ek == k) {
            envs.push((k.clone(), v.clone()));
        }
    }
    envs
}

/// Executes a real Zero-Node.js JS/TS/CSS (including Laravel/PHP Vite+Tailwind, monorepo subdirs,
/// custom build scripts, standalone Tailwind v4 Oxide, raw TS/JSX, Deno) or native Rust Cargo build
/// directly via allowlisted native binaries without Node.js.
async fn run_zero_node_js_css_build(
    working_dir: &Path,
    run_sub_dir: &str,
    framework: WebsiteRuntimeType,
    custom_build_script: &str,
    app_env_vars: &[(String, String)],
    config: &Config,
    executor: &dyn CommandExecutor,
) -> ZeroNodeBuildOutcome {
    let source_dir = resolve_project_source_dir(working_dir, run_sub_dir);
    let detected_stack = detect_zero_node_stack(&source_dir, framework);
    let mut logs = Vec::new();
    let mut succeeded = true;
    let mut ran_steps = 0usize;
    let now = Utc::now().to_rfc3339();

    if is_rust_runtime(framework) {
        if source_dir.join("Cargo.toml").is_file() {
            if executor.is_binary_available(AllowedBinary::Cargo) {
                ran_steps += 1;
                logs.push(format!(
                    "[{now}] Rust framework build: running `cargo build --release` in {}...",
                    source_dir.display()
                ));
                match executor
                    .run_with_env(
                        AllowedBinary::Cargo,
                        &["build", "--release"],
                        &[
                            ("PATH", "/usr/local/bin:/root/.cargo/bin:/usr/bin:/bin"),
                            ("HOME", "/root"),
                        ],
                        Some(&source_dir),
                        BUILD_TIMEOUT,
                    )
                    .await
                {
                    Ok(out) if out.success => {
                        logs.push(format!(
                            "[{}] Native Rust build (`cargo build --release`) succeeded.",
                            Utc::now().to_rfc3339()
                        ));
                    }
                    Ok(out) => {
                        succeeded = false;
                        let detail = if out.stderr.is_empty() {
                            out.stdout
                        } else {
                            out.stderr
                        };
                        logs.push(format!(
                            "[{}] `cargo build --release` exited ({:?}): {}",
                            Utc::now().to_rfc3339(),
                            out.exit_code,
                            detail.chars().take(400).collect::<String>()
                        ));
                    }
                    Err(err) => {
                        succeeded = false;
                        logs.push(format!(
                            "[{}] `cargo build --release` failed: {err}",
                            Utc::now().to_rfc3339()
                        ));
                    }
                }
            } else {
                logs.push(format!(
                    "[{now}] Detected Cargo.toml — Rust cargo toolchain not found on host."
                ));
            }
        }
        return ZeroNodeBuildOutcome {
            logs,
            succeeded,
            ran_steps,
            source_dir,
            detected_stack,
        };
    }

    if is_php_runtime(framework)
        && source_dir.join("composer.json").is_file()
        && !source_dir.join("vendor/autoload.php").is_file()
        && executor.is_binary_available(AllowedBinary::Composer)
    {
        ran_steps += 1;
        logs.push(format!(
            "[{now}] PHP Composer project detected: running `composer install --no-dev --optimize-autoloader`..."
        ));
        match executor
            .run_with_env(
                AllowedBinary::Composer,
                &[
                    "install",
                    "--no-interaction",
                    "--no-progress",
                    "--prefer-dist",
                    "--no-dev",
                    "--optimize-autoloader",
                ],
                &[
                    ("COMPOSER_ALLOW_SUPERUSER", "1"),
                    ("PATH", "/usr/local/bin:/usr/bin:/bin"),
                    ("HOME", "/tmp"),
                ],
                Some(&source_dir),
                BUILD_TIMEOUT,
            )
            .await
        {
            Ok(out) if out.success => {
                logs.push(format!(
                    "[{}] `composer install` completed cleanly.",
                    Utc::now().to_rfc3339()
                ));
            }
            Ok(out) => {
                succeeded = false;
                let detail = if out.stderr.is_empty() {
                    out.stdout
                } else {
                    out.stderr
                };
                logs.push(format!(
                    "[{}] `composer install` exited ({:?}): {}",
                    Utc::now().to_rfc3339(),
                    out.exit_code,
                    detail.chars().take(300).collect::<String>()
                ));
            }
            Err(err) => {
                succeeded = false;
                logs.push(format!(
                    "[{}] `composer install` error: {err}",
                    Utc::now().to_rfc3339()
                ));
            }
        }
    }

    if !is_js_or_css_runtime(framework) {
        return ZeroNodeBuildOutcome {
            logs,
            succeeded,
            ran_steps,
            source_dir,
            detected_stack,
        };
    }

    let bun_available = executor.is_binary_available(AllowedBinary::Bun);
    let shim_dir_opt = if bun_available {
        let target_shim_dir = resolve_zero_node_shim_dir(config);
        let bun_path = PathBuf::from(bun_binary_path());
        match ensure_zero_node_compat_shims(&target_shim_dir, &bun_path) {
            Ok(dir) => Some(dir),
            Err(err) => {
                logs.push(format!(
                    "[{}] Warning: Zero-Node compat shims skipped ({err}); falling back to direct bun binary.",
                    Utc::now().to_rfc3339()
                ));
                None
            }
        }
    } else {
        None
    };

    let has_package_json = source_dir.join("package.json").is_file();
    let has_pkg_build_script = package_json_has_script(&source_dir, "build");
    let has_deno_json =
        source_dir.join("deno.json").is_file() || source_dir.join("deno.jsonc").is_file();
    let tailwind_pair = find_tailwind_input_output(&source_dir);
    let raw_ts_entry = find_raw_ts_entry(&source_dir);
    let trimmed_custom = custom_build_script.trim();
    let mut ran_js_build_step = false;

    let dev_envs = prepare_zero_node_build_env(
        config,
        "development",
        app_env_vars,
        shim_dir_opt.as_deref(),
    );
    let dev_env_refs: Vec<(&str, &str)> = dev_envs
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let prod_envs = prepare_zero_node_build_env(
        config,
        "production",
        app_env_vars,
        shim_dir_opt.as_deref(),
    );
    let prod_env_refs: Vec<(&str, &str)> = prod_envs
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();

    if has_package_json {
        if bun_available {
            ran_steps += 1;
            logs.push(format!(
                "[{now}] Zero-Node.js ({detected_stack}): installing dependencies via Bun in {} (no Node.js required)...",
                source_dir.display()
            ));
            match executor
                .run_with_env(
                    AllowedBinary::Bun,
                    &["install", "--no-progress"],
                    &dev_env_refs,
                    Some(&source_dir),
                    BUILD_TIMEOUT,
                )
                .await
            {
                Ok(out) if out.success => {
                    logs.push(format!(
                        "[{}] Bun install succeeded.",
                        Utc::now().to_rfc3339()
                    ));
                    if !trimmed_custom.is_empty() {
                        match translate_zero_node_build_command(trimmed_custom) {
                            Ok((bin, owned_args, display)) => {
                                if executor.is_binary_available(bin) {
                                    ran_steps += 1;
                                    ran_js_build_step = true;
                                    let arg_refs: Vec<&str> =
                                        owned_args.iter().map(String::as_str).collect();
                                    logs.push(format!(
                                        "[{}] Running custom Zero-Node build: `{display}`...",
                                        Utc::now().to_rfc3339()
                                    ));
                                    match executor
                                        .run_with_env(
                                            bin,
                                            &arg_refs,
                                            &prod_env_refs,
                                            Some(&source_dir),
                                            BUILD_TIMEOUT,
                                        )
                                        .await
                                    {
                                        Ok(build_out) if build_out.success => {
                                            logs.push(format!(
                                                "[{}] Custom Zero-Node build (`{display}`) completed cleanly.",
                                                Utc::now().to_rfc3339()
                                            ));
                                        }
                                        Ok(build_out) => {
                                            succeeded = false;
                                            let detail = if build_out.stderr.is_empty() {
                                                build_out.stdout
                                            } else {
                                                build_out.stderr
                                            };
                                            logs.push(format!(
                                                "[{}] Custom Zero-Node build (`{display}`) exited ({:?}): {}",
                                                Utc::now().to_rfc3339(),
                                                build_out.exit_code,
                                                detail.chars().take(400).collect::<String>()
                                            ));
                                        }
                                        Err(err) => {
                                            succeeded = false;
                                            logs.push(format!(
                                                "[{}] Custom Zero-Node build (`{display}`) failed: {err}",
                                                Utc::now().to_rfc3339()
                                            ));
                                        }
                                    }
                                } else {
                                    succeeded = false;
                                    logs.push(format!(
                                        "[{}] Required binary '{}' for custom build `{display}` is not installed.",
                                        Utc::now().to_rfc3339(),
                                        bin.label()
                                    ));
                                }
                            }
                            Err(err) => {
                                succeeded = false;
                                logs.push(format!(
                                    "[{}] Rejected custom buildScript: {err}",
                                    Utc::now().to_rfc3339()
                                ));
                            }
                        }
                    } else if has_pkg_build_script {
                        ran_steps += 1;
                        ran_js_build_step = true;
                        match executor
                            .run_with_env(
                                AllowedBinary::Bun,
                                &["--bun", "run", "build"],
                                &prod_env_refs,
                                Some(&source_dir),
                                BUILD_TIMEOUT,
                            )
                            .await
                        {
                            Ok(build_out) if build_out.success => {
                                logs.push(format!(
                                    "[{}] Zero-Node.js framework build (`bun --bun run build`) completed cleanly.",
                                    Utc::now().to_rfc3339()
                                ));
                            }
                            Ok(build_out) => {
                                succeeded = false;
                                let detail = if build_out.stderr.is_empty() {
                                    build_out.stdout
                                } else {
                                    build_out.stderr
                                };
                                let brief: String = detail.chars().take(400).collect();
                                logs.push(format!(
                                    "[{}] `bun --bun run build` exited ({:?}): {brief}",
                                    Utc::now().to_rfc3339(),
                                    build_out.exit_code
                                ));
                            }
                            Err(err) => {
                                succeeded = false;
                                logs.push(format!(
                                    "[{}] `bun --bun run build` failed: {err}",
                                    Utc::now().to_rfc3339()
                                ));
                            }
                        }
                    }
                }
                Ok(out) => {
                    succeeded = false;
                    let detail = if out.stderr.is_empty() {
                        out.stdout
                    } else {
                        out.stderr
                    };
                    let brief: String = detail.chars().take(400).collect();
                    logs.push(format!(
                        "[{}] `bun install` exited ({:?}): {brief}",
                        Utc::now().to_rfc3339(),
                        out.exit_code
                    ));
                }
                Err(err) => {
                    succeeded = false;
                    logs.push(format!(
                        "[{}] `bun install` error: {err}",
                        Utc::now().to_rfc3339()
                    ));
                }
            }
        } else {
            succeeded = false;
            logs.push(format!(
                "[{now}] Detected package.json in {} — install Bun (Zero-Node.js) via Software Store or enable Auto-Install Toolchain to build without Node.js.",
                source_dir.display()
            ));
        }
    } else if !trimmed_custom.is_empty() {
        match translate_zero_node_build_command(trimmed_custom) {
            Ok((bin, owned_args, display)) => {
                if executor.is_binary_available(bin) {
                    ran_steps += 1;
                    ran_js_build_step = true;
                    let arg_refs: Vec<&str> = owned_args.iter().map(String::as_str).collect();
                    match executor
                        .run_with_env(
                            bin,
                            &arg_refs,
                            &prod_env_refs,
                            Some(&source_dir),
                            BUILD_TIMEOUT,
                        )
                        .await
                    {
                        Ok(out) if out.success => logs.push(format!(
                            "[{}] Custom Zero-Node build (`{display}`) completed cleanly.",
                            Utc::now().to_rfc3339()
                        )),
                        Ok(out) => {
                            succeeded = false;
                            let detail = if out.stderr.is_empty() {
                                out.stdout
                            } else {
                                out.stderr
                            };
                            logs.push(format!(
                                "[{}] Custom Zero-Node build (`{display}`) exited ({:?}): {}",
                                Utc::now().to_rfc3339(),
                                out.exit_code,
                                detail.chars().take(400).collect::<String>()
                            ));
                        }
                        Err(err) => {
                            succeeded = false;
                            logs.push(format!(
                                "[{}] Custom Zero-Node build (`{display}`) failed: {err}",
                                Utc::now().to_rfc3339()
                            ));
                        }
                    }
                } else {
                    succeeded = false;
                    logs.push(format!(
                        "[{now}] Binary '{}' required for `{display}` is not installed.",
                        bin.label()
                    ));
                }
            }
            Err(err) => {
                succeeded = false;
                logs.push(format!("[{now}] Invalid buildScript: {err}"));
            }
        }
    } else if has_deno_json && executor.is_binary_available(AllowedBinary::Deno) {
        let deno_raw = std::fs::read_to_string(source_dir.join("deno.json"))
            .or_else(|_| std::fs::read_to_string(source_dir.join("deno.jsonc")))
            .unwrap_or_default();
        if deno_raw.contains("\"build\"") {
            ran_steps += 1;
            ran_js_build_step = true;
            match executor
                .run_with_env(
                    AllowedBinary::Deno,
                    &["task", "build"],
                    &prod_env_refs,
                    Some(&source_dir),
                    BUILD_TIMEOUT,
                )
                .await
            {
                Ok(out) if out.success => logs.push(format!(
                    "[{}] Zero-Node.js Deno build (`deno task build`) completed cleanly.",
                    Utc::now().to_rfc3339()
                )),
                Ok(out) => {
                    succeeded = false;
                    logs.push(format!(
                        "[{}] `deno task build` exited ({:?}): {}",
                        Utc::now().to_rfc3339(),
                        out.exit_code,
                        out.stderr.chars().take(300).collect::<String>()
                    ));
                }
                Err(err) => {
                    succeeded = false;
                    logs.push(format!(
                        "[{}] `deno task build` error: {err}",
                        Utc::now().to_rfc3339()
                    ));
                }
            }
        }
    }

    // Standalone Tailwind CSS v4 native binary (Rust Oxide engine — ZERO Node.js!)
    if let Some((inp_path, out_path)) = tailwind_pair {
        if !ran_js_build_step && executor.is_binary_available(AllowedBinary::TailwindCli) {
            ran_steps += 1;
            if let Some(parent) = out_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let inp_str = inp_path.display().to_string();
            let out_str = out_path.display().to_string();
            match executor
                .run_with_env(
                    AllowedBinary::TailwindCli,
                    &["-i", &inp_str, "-o", &out_str, "--minify"],
                    &prod_env_refs,
                    Some(&source_dir),
                    BUILD_TIMEOUT,
                )
                .await
            {
                Ok(out) if out.success => {
                    logs.push(format!(
                        "[{}] Tailwind CSS Standalone CLI compiled {} -> {} (Zero-Node.js, minified).",
                        Utc::now().to_rfc3339(),
                        inp_path.display(),
                        out_path.display()
                    ));
                }
                Ok(out) => {
                    succeeded = false;
                    let detail = if out.stderr.is_empty() {
                        out.stdout
                    } else {
                        out.stderr
                    };
                    logs.push(format!(
                        "[{}] Tailwind CSS standalone build exited ({:?}): {}",
                        Utc::now().to_rfc3339(),
                        out.exit_code,
                        detail.chars().take(300).collect::<String>()
                    ));
                }
                Err(err) => {
                    succeeded = false;
                    logs.push(format!(
                        "[{}] Tailwind CSS standalone build error: {err}",
                        Utc::now().to_rfc3339()
                    ));
                }
            }
        }
    }

    // Raw TypeScript / JSX / TSX frontend bundle via native Bun bundler (zero package.json/Node.js!)
    if !ran_js_build_step && !has_package_json && !has_deno_json && is_static_runtime(framework) {
        if let Some(entry_path) = raw_ts_entry {
            if bun_available {
                ran_steps += 1;
                let entry_str = entry_path.display().to_string();
                let out_dir = source_dir.join("dist").display().to_string();
                match executor
                    .run_with_env(
                        AllowedBinary::Bun,
                        &[
                            "build",
                            &entry_str,
                            "--outdir",
                            &out_dir,
                            "--target=browser",
                            "--minify",
                        ],
                        &prod_env_refs,
                        Some(&source_dir),
                        BUILD_TIMEOUT,
                    )
                    .await
                {
                    Ok(out) if out.success => {
                        logs.push(format!(
                            "[{}] Bun Native Bundler compiled {} -> {} (Zero-Node.js, no package.json required).",
                            Utc::now().to_rfc3339(),
                            entry_path.display(),
                            out_dir
                        ));
                    }
                    Ok(out) => {
                        succeeded = false;
                        let detail = if out.stderr.is_empty() {
                            out.stdout
                        } else {
                            out.stderr
                        };
                        logs.push(format!(
                            "[{}] `bun build` exited ({:?}): {}",
                            Utc::now().to_rfc3339(),
                            out.exit_code,
                            detail.chars().take(300).collect::<String>()
                        ));
                    }
                    Err(err) => {
                        succeeded = false;
                        logs.push(format!(
                            "[{}] `bun build` error: {err}",
                            Utc::now().to_rfc3339()
                        ));
                    }
                }
            }
        }
    }

    ZeroNodeBuildOutcome {
        logs,
        succeeded,
        ran_steps,
        source_dir,
        detected_stack,
    }
}

fn default_rewrite_preset(fw: WebsiteRuntimeType) -> RewritePresetType {
    match fw {
        WebsiteRuntimeType::StaticHtmlSpa | WebsiteRuntimeType::ViteSpa => {
            RewritePresetType::SpaHistory
        }
        WebsiteRuntimeType::Php83Fpm | WebsiteRuntimeType::PhpSymfony7 => {
            RewritePresetType::Laravel
        }
        WebsiteRuntimeType::NextJs15 => RewritePresetType::NextjsProxy,
        WebsiteRuntimeType::Nuxt3 => RewritePresetType::NuxtNitro,
        WebsiteRuntimeType::SvelteKit2 => RewritePresetType::SveltekitNode,
        WebsiteRuntimeType::Astro5 => RewritePresetType::AstroHybrid,
        WebsiteRuntimeType::ActixWebRust
        | WebsiteRuntimeType::AxumRust
        | WebsiteRuntimeType::RocketRust => RewritePresetType::RustProxy,
        _ => RewritePresetType::ApiProxy,
    }
}

fn unit_name_for_domain(domain: &Domain) -> Result<ServiceName, PanelError> {
    let sanitized: String = domain
        .as_str()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let candidate = format!("ferrous-app-{sanitized}");
    let truncated: String = candidate.chars().take(60).collect();
    ServiceName::parse(&truncated)
}

fn validate_exec_start(raw: &str) -> Result<String, PanelError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 512 {
        return Err(PanelError::Validation(
            "execCommand must be 1..=512 characters".to_string(),
        ));
    }
    if trimmed.contains('\0')
        || trimmed.contains('\n')
        || trimmed.contains('\r')
        || trimmed.contains(';')
        || trimmed.contains("&&")
        || trimmed.contains("||")
        || trimmed.contains('|')
        || trimmed.contains('`')
        || trimmed.contains("$(")
    {
        return Err(PanelError::Forbidden(
            "execCommand contains forbidden shell/control metacharacters".to_string(),
        ));
    }
    Ok(trimmed.to_string())
}

fn validate_env_var(var: &EnvVar) -> Result<(String, String), PanelError> {
    let key = var.key.trim();
    if key.is_empty()
        || key.len() > 64
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        || key.bytes().next().is_some_and(|b| b.is_ascii_digit())
    {
        return Err(PanelError::Validation(format!(
            "invalid environment variable key '{key}'"
        )));
    }
    let val = var.value.trim();
    if val.contains('\0') || val.contains('\n') || val.contains('\r') {
        return Err(PanelError::Forbidden(
            "environment variable value contains forbidden control characters".to_string(),
        ));
    }
    Ok((key.to_string(), val.to_string()))
}

const MASKED_ENV_VALUE: &str = "••••••••";

fn is_secret_env_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    upper.contains("PASSWORD")
        || upper.contains("PASS")
        || upper.contains("SECRET")
        || upper.contains("TOKEN")
        || upper.contains("KEY")
        || upper == "DATABASE_URL"
        || upper.contains("DSN")
        || upper.contains("PRIVATE")
        || upper.contains("CREDENTIAL")
}

fn mask_secret_env_vars(vars: &[EnvVar]) -> Vec<EnvVar> {
    vars.iter()
        .map(|ev| {
            if is_secret_env_key(&ev.key) && !ev.value.is_empty() {
                EnvVar {
                    key: ev.key.clone(),
                    value: MASKED_ENV_VALUE.to_string(),
                }
            } else {
                ev.clone()
            }
        })
        .collect()
}

fn write_app_env_file(
    config: &Config,
    unit: &ServiceName,
    env_vars: &[(String, String)],
) -> Result<PathBuf, PanelError> {
    use std::os::unix::fs::PermissionsExt as _;

    let env_dir = config.data_dir.join("app-env");
    std::fs::create_dir_all(&env_dir)?;
    let _ = std::fs::set_permissions(&env_dir, std::fs::Permissions::from_mode(0o700));
    let env_path = env_dir.join(format!("{}.env", unit.as_str()));

    let mut body = String::from("# Managed by FerrousPanel (mode 0600)\n");
    for (k, v) in env_vars {
        let escaped = v.replace('\\', "\\\\").replace('"', "\\\"");
        body.push_str(&format!("{k}=\"{escaped}\"\n"));
    }
    atomic_write_file(&env_path, body.as_bytes(), 0o600)?;
    Ok(env_path)
}

#[allow(clippy::too_many_arguments)]
pub fn render_systemd_unit_for_user(
    app_name: &str,
    domain: &Domain,
    working_dir: &Path,
    exec_start: &str,
    memory_limit_mb: u64,
    env_vars: &[(String, String)],
    env_file_path: Option<&Path>,
    system_user: Option<&str>,
) -> String {
    let run_user = system_user
        .map(str::trim)
        .filter(|u| !u.is_empty() && !u.eq_ignore_ascii_case("root"))
        .unwrap_or("www-data");
    let is_dedicated_user = run_user != "www-data";

    let mut out = String::new();
    out.push_str("[Unit]\n");
    out.push_str(&format!(
        "Description=FerrousPanel App {} ({})\n",
        app_name.replace(['\n', '\r'], " "),
        domain
    ));
    out.push_str("After=network.target\n\n");
    out.push_str("[Service]\n");
    out.push_str("Type=simple\n");
    out.push_str(&format!("User={run_user}\n"));
    out.push_str(&format!("Group={run_user}\n"));
    out.push_str(&format!("WorkingDirectory={}\n", working_dir.display()));
    out.push_str(&format!("ExecStart={exec_start}\n"));
    out.push_str("Restart=on-failure\n");
    out.push_str("RestartSec=3\n");
    if memory_limit_mb > 0 {
        out.push_str(&format!("MemoryMax={memory_limit_mb}M\n"));
    }
    out.push_str("NoNewPrivileges=true\n");
    out.push_str("PrivateTmp=true\n");
    out.push_str("ProtectKernelTunables=true\n");
    out.push_str("ProtectControlGroups=true\n");
    if is_dedicated_user {
        out.push_str("ProtectSystem=strict\n");
        out.push_str("ProtectHome=true\n");
        out.push_str("CapabilityBoundingSet=\n");
        out.push_str("AmbientCapabilities=\n");
        out.push_str(&format!("ReadWritePaths={}\n", working_dir.display()));
    }
    if !env_vars.iter().any(|(k, _)| k == "PATH") {
        out.push_str(&format!(
            "Environment=\"PATH={ZERO_NODE_SYSTEM_SHIM_DIR}:/usr/local/bin:/usr/bin:/bin\"\n"
        ));
    }
    if !env_vars.iter().any(|(k, _)| k == "HOME") {
        if is_dedicated_user {
            out.push_str(&format!("Environment=\"HOME={}\"\n", working_dir.display()));
        } else {
            out.push_str("Environment=\"HOME=/var/www\"\n");
        }
    }
    if !env_vars.iter().any(|(k, _)| k == "XDG_CACHE_HOME") {
        out.push_str("Environment=\"XDG_CACHE_HOME=/tmp/.cache\"\n");
    }
    if !env_vars
        .iter()
        .any(|(k, _)| k == "BUN_RUNTIME_TRANSPILER_CACHE_PATH")
    {
        out.push_str("Environment=\"BUN_RUNTIME_TRANSPILER_CACHE_PATH=/tmp/ferrous-bun-cache\"\n");
    }
    if let Some(env_path) = env_file_path {
        out.push_str(&format!("EnvironmentFile=-{}\n", env_path.display()));
    } else {
        for (k, v) in env_vars {
            let escaped = v.replace('\\', "\\\\").replace('"', "\\\"");
            out.push_str(&format!("Environment=\"{k}={escaped}\"\n"));
        }
    }
    out.push_str("\n[Install]\n");
    out.push_str("WantedBy=multi-user.target\n");
    out
}

pub fn render_systemd_unit_with_env_file(
    app_name: &str,
    domain: &Domain,
    working_dir: &Path,
    exec_start: &str,
    memory_limit_mb: u64,
    env_vars: &[(String, String)],
    env_file_path: Option<&Path>,
) -> String {
    render_systemd_unit_for_user(
        app_name,
        domain,
        working_dir,
        exec_start,
        memory_limit_mb,
        env_vars,
        env_file_path,
        None,
    )
}

pub fn render_systemd_unit(
    app_name: &str,
    domain: &Domain,
    working_dir: &Path,
    exec_start: &str,
    memory_limit_mb: u64,
    env_vars: &[(String, String)],
) -> String {
    render_systemd_unit_with_env_file(
        app_name,
        domain,
        working_dir,
        exec_start,
        memory_limit_mb,
        env_vars,
        None,
    )
}

async fn ensure_wwwroot_ownership(
    working_dir: &Path,
    config: &Config,
    executor: &dyn CommandExecutor,
) {
    if config.is_production() && executor.is_binary_available(AllowedBinary::Chown) {
        let dir_str = working_dir.display().to_string();
        if let Ok(out) = executor
            .run(
                AllowedBinary::Chown,
                &["-R", "www-data:www-data", "--", &dir_str],
                SYSTEMD_TIMEOUT,
            )
            .await
        {
            if !out.success {
                tracing::warn!(
                    path = %dir_str,
                    stderr = %out.stderr,
                    "chown www-data on wwwroot returned non-zero"
                );
            }
        }
    }
}

async fn verify_unit_active_or_journal(
    executor: &dyn CommandExecutor,
    unit_file: &str,
) -> Result<(), PanelError> {
    let active_out = executor
        .run(
            AllowedBinary::Systemctl,
            &["is-active", unit_file],
            SYSTEMD_TIMEOUT,
        )
        .await?;
    if active_out.success && active_out.stdout.trim() == "active" {
        return Ok(());
    }
    let journal_tail = if executor.is_binary_available(AllowedBinary::Journalctl) {
        executor
            .run(
                AllowedBinary::Journalctl,
                &["-u", unit_file, "-n", "30", "--no-pager"],
                SYSTEMD_TIMEOUT,
            )
            .await
            .map(|o| {
                if !o.stdout.trim().is_empty() {
                    o.stdout.trim().to_string()
                } else {
                    o.stderr.trim().to_string()
                }
            })
            .unwrap_or_default()
    } else {
        String::new()
    };
    let state_txt = if active_out.stdout.trim().is_empty() {
        active_out.stderr.trim().to_string()
    } else {
        active_out.stdout.trim().to_string()
    };
    let detail = if journal_tail.is_empty() {
        format!("service {unit_file} is not active (state={state_txt})")
    } else {
        format!("service {unit_file} failed to stay active (state={state_txt}):\n{journal_tail}")
    };
    Err(PanelError::CommandFailed {
        binary: "systemctl",
        exit_code: active_out.exit_code,
        stderr: detail,
    })
}

fn host_has_ssh_deploy_key() -> bool {
    [
        "/root/.ssh/id_ed25519",
        "/root/.ssh/id_rsa",
        "/root/.ssh/id_ecdsa",
    ]
    .iter()
    .any(|p| Path::new(p).is_file())
}

fn normalize_git_repo_and_branch(
    repo_raw: &str,
    branch_raw: &str,
) -> Result<(String, Option<String>), PanelError> {
    let trimmed = validate_no_flag_injection(repo_raw, "gitRepoUrl")?;
    let mut url = trimmed.trim_end_matches('/').to_string();
    let mut extracted_branch: Option<String> = None;
    let keep_ssh = host_has_ssh_deploy_key();

    // Convert SSH `git@github.com:owner/repo.git` to `https://` ONLY when no host SSH key is configured
    if !keep_ssh {
        if let Some(rest) = url.strip_prefix("git@") {
            if let Some((host, path)) = rest.split_once(':') {
                if !host.is_empty() && !path.is_empty() {
                    url = format!("https://{host}/{}", path.trim_start_matches('/'));
                }
            }
        } else if let Some(rest) = url.strip_prefix("ssh://git@") {
            if let Some((host, path)) = rest.split_once('/') {
                if !host.is_empty() && !path.is_empty() {
                    let clean_host = host.split(':').next().unwrap_or(host);
                    url = format!("https://{clean_host}/{path}");
                }
            }
        }
    }

    if !url.starts_with("https://")
        && !url.starts_with("http://")
        && !url.starts_with("git@")
        && !url.starts_with("ssh://")
    {
        return Err(PanelError::Validation(
            "gitRepoUrl must start with https://, http://, ssh://, or git@".to_string(),
        ));
    }

    // Handle browser URLs such as `https://github.com/owner/repo/tree/main` or `/blob/dev/...`
    for marker in ["/-/tree/", "/tree/", "/-/blob/", "/blob/"] {
        if let Some((base, tail)) = url.split_once(marker) {
            let seg = tail.split('/').next().unwrap_or("").trim();
            if !seg.is_empty() {
                extracted_branch = Some(seg.to_string());
            }
            url = base.trim_end_matches('/').to_string();
            break;
        }
    }

    if url.starts_with("https://") || url.starts_with("http://") {
        let validated = crate::modules::files::parse_and_validate_remote_url(&url)?;
        url = validated.url;
    } else {
        // Validate SSH git remote host against loopback / internal SSRF targets
        let host_part = if let Some(rest) = url.strip_prefix("git@") {
            rest.split(':').next().unwrap_or("")
        } else if let Some(rest) = url.strip_prefix("ssh://") {
            let authority = rest.split('/').next().unwrap_or("");
            let host_only = authority.rsplit('@').next().unwrap_or(authority);
            host_only.split(':').next().unwrap_or("")
        } else {
            ""
        };
        let lower_host = host_part.trim().to_ascii_lowercase();
        if lower_host.is_empty()
            || lower_host == "localhost"
            || lower_host.ends_with(".localhost")
            || lower_host.ends_with(".local")
            || lower_host.ends_with(".internal")
            || lower_host
                .parse::<std::net::IpAddr>()
                .is_ok_and(crate::modules::files::is_forbidden_ssrf_ip)
        {
            return Err(PanelError::Forbidden(
                "gitRepoUrl SSH remote target cannot point to loopback or internal hosts".to_string(),
            ));
        }
    }

    let explicit_branch = branch_raw.trim();
    let branch_opt = if !explicit_branch.is_empty() {
        let b = validate_no_flag_injection(explicit_branch, "gitBranch")?;
        Some(b.to_string())
    } else {
        extracted_branch
    };

    if let Some(ref b) = branch_opt {
        if !b
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-' | b'/'))
            || b.contains("..")
        {
            return Err(PanelError::Validation(
                "gitBranch contains invalid characters".to_string(),
            ));
        }
    }

    Ok((url, branch_opt))
}

async fn clone_or_sync_git_repository(
    executor: &dyn CommandExecutor,
    working_dir: &Path,
    repo_raw: &str,
    branch_raw: &str,
    auto_install_git: bool,
) -> Result<(String, String, String), PanelError> {
    let (safe_repo, branch_opt) = normalize_git_repo_and_branch(repo_raw, branch_raw)?;
    if !executor.is_binary_available(AllowedBinary::Git)
        && auto_install_git
        && executor.is_binary_available(AllowedBinary::AptGet)
    {
        let noninteractive = [("DEBIAN_FRONTEND", "noninteractive")];
        let _ = executor
            .run_with_env(
                AllowedBinary::AptGet,
                &["update", "-qq"],
                &noninteractive,
                None,
                BUILD_TIMEOUT,
            )
            .await;
        let _ = executor
            .run_with_env(
                AllowedBinary::AptGet,
                &["install", "-y", "-qq", "git", "ca-certificates"],
                &noninteractive,
                None,
                BUILD_TIMEOUT,
            )
            .await;
    }

    if !executor.is_binary_available(AllowedBinary::Git) {
        return Err(PanelError::Conflict(
            "Chưa cài đặt `git` trên máy chủ (chạy: sudo apt-get install -y git).".to_string(),
        ));
    }

    if auto_install_git {
        if safe_repo.starts_with("https://") || safe_repo.starts_with("http://") {
            let parsed = crate::modules::files::parse_and_validate_remote_url(&safe_repo)?;
            let addrs: Vec<std::net::SocketAddr> =
                tokio::net::lookup_host((parsed.host.as_str(), parsed.port))
                    .await
                    .map_err(|e| {
                        PanelError::Validation(format!(
                            "DNS lookup failed for git host '{}': {e}",
                            parsed.host
                        ))
                    })?
                    .collect();
            if addrs.is_empty()
                || addrs
                    .iter()
                    .any(|a| crate::modules::files::is_forbidden_ssrf_ip(a.ip()))
            {
                return Err(PanelError::Forbidden(format!(
                    "gitRepoUrl host '{}' resolved to missing or forbidden non-public IP",
                    parsed.host
                )));
            }
        } else {
            let (ssh_host, ssh_port) = if let Some(rest) = safe_repo.strip_prefix("git@") {
                (rest.split(':').next().unwrap_or("").trim(), 22u16)
            } else if let Some(rest) = safe_repo.strip_prefix("ssh://") {
                let auth = rest.split('/').next().unwrap_or("");
                let hp = auth.rsplit('@').next().unwrap_or(auth);
                if let Some((h, p)) = hp.rsplit_once(':') {
                    (h.trim(), p.parse::<u16>().unwrap_or(22))
                } else {
                    (hp.trim(), 22u16)
                }
            } else {
                ("", 22u16)
            };
            let addrs: Vec<std::net::SocketAddr> = tokio::net::lookup_host((ssh_host, ssh_port))
                .await
                .map_err(|e| {
                    PanelError::Validation(format!(
                        "DNS lookup failed for SSH git host '{ssh_host}': {e}"
                    ))
                })?
                .collect();
            if addrs.is_empty()
                || addrs
                    .iter()
                    .any(|a| crate::modules::files::is_forbidden_ssrf_ip(a.ip()))
            {
                return Err(PanelError::Forbidden(format!(
                    "gitRepoUrl SSH host '{ssh_host}' resolved to missing or forbidden non-public IP"
                )));
            }
        }
    }

    std::fs::create_dir_all(working_dir)?;
    let allow_proto = if safe_repo.starts_with("git@") || safe_repo.starts_with("ssh://") {
        "https:http:ssh"
    } else {
        "https:http"
    };
    let git_env = [
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_ALLOW_PROTOCOL", allow_proto),
        (
            "GIT_SSH_COMMAND",
            "ssh -o BatchMode=yes -o StrictHostKeyChecking=accept-new",
        ),
    ];

    if working_dir.join(".git").exists() {
        let _ = executor
            .run_with_env(
                AllowedBinary::Git,
                &[
                    "-c",
                    "protocol.file.allow=never",
                    "-c",
                    "protocol.ext.allow=never",
                    "-c",
                    "core.symlinks=false",
                    "remote",
                    "set-url",
                    "origin",
                    "--",
                    &safe_repo,
                ],
                &git_env,
                Some(working_dir),
                SYSTEMD_TIMEOUT,
            )
            .await;

        let target_branch = branch_opt.as_deref().unwrap_or("HEAD");
        let pull_out = if let Some(ref b) = branch_opt {
            let fetch = executor
                .run_with_env(
                    AllowedBinary::Git,
                    &[
                        "-c",
                        "protocol.file.allow=never",
                        "-c",
                        "protocol.ext.allow=never",
                        "-c",
                        "core.symlinks=false",
                        "fetch",
                        "--depth",
                        "1",
                        "origin",
                        b,
                    ],
                    &git_env,
                    Some(working_dir),
                    BUILD_TIMEOUT,
                )
                .await?;
            if fetch.success {
                executor
                    .run_with_env(
                        AllowedBinary::Git,
                        &[
                            "-c",
                            "protocol.file.allow=never",
                            "-c",
                            "protocol.ext.allow=never",
                            "-c",
                            "core.symlinks=false",
                            "reset",
                            "--hard",
                            "FETCH_HEAD",
                        ],
                        &git_env,
                        Some(working_dir),
                        SYSTEMD_TIMEOUT,
                    )
                    .await?
            } else {
                executor
                    .run_with_env(
                        AllowedBinary::Git,
                        &[
                            "-c",
                            "protocol.file.allow=never",
                            "-c",
                            "protocol.ext.allow=never",
                            "-c",
                            "core.symlinks=false",
                            "pull",
                            "--ff-only",
                            "--",
                            "origin",
                            b,
                        ],
                        &git_env,
                        Some(working_dir),
                        BUILD_TIMEOUT,
                    )
                    .await?
            }
        } else {
            executor
                .run_with_env(
                    AllowedBinary::Git,
                    &[
                        "-c",
                        "protocol.file.allow=never",
                        "-c",
                        "protocol.ext.allow=never",
                        "-c",
                        "core.symlinks=false",
                        "pull",
                        "--ff-only",
                    ],
                    &git_env,
                    Some(working_dir),
                    BUILD_TIMEOUT,
                )
                .await?
        };
        if !pull_out.success {
            return Err(PanelError::CommandFailed {
                binary: "git",
                exit_code: pull_out.exit_code,
                stderr: format!(
                    "git pull failed for '{safe_repo}' (branch '{target_branch}'): {}",
                    pull_out.stderr.trim()
                ),
            });
        }
        return Ok((
            safe_repo.clone(),
            target_branch.to_string(),
            format!(
                "[{}] Synced repository {safe_repo} (branch '{target_branch}')",
                Utc::now().to_rfc3339()
            ),
        ));
    }

    let dir_empty = std::fs::read_dir(working_dir)
        .map(|mut rd| rd.next().is_none())
        .unwrap_or(true);

    if dir_empty {
        let dest_str = working_dir.display().to_string();
        let mut clone_out = if let Some(ref b) = branch_opt {
            executor
                .run_with_env(
                    AllowedBinary::Git,
                    &[
                        "-c",
                        "protocol.file.allow=never",
                        "-c",
                        "protocol.ext.allow=never",
                        "-c",
                        "core.symlinks=false",
                        "clone",
                        "--depth",
                        "1",
                        "--branch",
                        b,
                        "--",
                        &safe_repo,
                        &dest_str,
                    ],
                    &git_env,
                    None,
                    BUILD_TIMEOUT,
                )
                .await?
        } else {
            executor
                .run_with_env(
                    AllowedBinary::Git,
                    &[
                        "-c",
                        "protocol.file.allow=never",
                        "-c",
                        "protocol.ext.allow=never",
                        "-c",
                        "core.symlinks=false",
                        "clone",
                        "--depth",
                        "1",
                        "--",
                        &safe_repo,
                        &dest_str,
                    ],
                    &git_env,
                    None,
                    BUILD_TIMEOUT,
                )
                .await?
        };

        // If user left default branch 'main' on a repo whose default branch is 'master', retry without --branch
        if !clone_out.success && branch_opt.is_some() {
            let empty_after_fail = std::fs::read_dir(working_dir)
                .map(|mut rd| rd.next().is_none())
                .unwrap_or(true);
            if empty_after_fail {
                if let Ok(fallback_out) = executor
                    .run_with_env(
                        AllowedBinary::Git,
                        &[
                            "-c",
                            "protocol.file.allow=never",
                            "-c",
                            "protocol.ext.allow=never",
                            "-c",
                            "core.symlinks=false",
                            "clone",
                            "--depth",
                            "1",
                            "--",
                            &safe_repo,
                            &dest_str,
                        ],
                        &git_env,
                        None,
                        BUILD_TIMEOUT,
                    )
                    .await
                {
                    if fallback_out.success {
                        clone_out = fallback_out;
                    }
                }
            }
        }

        if !clone_out.success {
            return Err(PanelError::CommandFailed {
                binary: "git",
                exit_code: clone_out.exit_code,
                stderr: format!(
                    "git clone failed for '{safe_repo}': {}",
                    clone_out.stderr.trim()
                ),
            });
        }
    } else {
        // Directory already has placeholder files (e.g. index.html): initialize git in-place and reset to remote HEAD
        let _ = executor
            .run_with_env(
                AllowedBinary::Git,
                &[
                    "-c",
                    "protocol.file.allow=never",
                    "-c",
                    "protocol.ext.allow=never",
                    "-c",
                    "core.symlinks=false",
                    "init",
                ],
                &git_env,
                Some(working_dir),
                SYSTEMD_TIMEOUT,
            )
            .await;
        let _ = executor
            .run_with_env(
                AllowedBinary::Git,
                &["remote", "remove", "origin"],
                &git_env,
                Some(working_dir),
                SYSTEMD_TIMEOUT,
            )
            .await;
        let _ = executor
            .run_with_env(
                AllowedBinary::Git,
                &["remote", "add", "origin", "--", &safe_repo],
                &git_env,
                Some(working_dir),
                SYSTEMD_TIMEOUT,
            )
            .await;
        let mut fetch_out = if let Some(ref b) = branch_opt {
            executor
                .run_with_env(
                    AllowedBinary::Git,
                    &[
                        "-c",
                        "protocol.file.allow=never",
                        "-c",
                        "protocol.ext.allow=never",
                        "-c",
                        "core.symlinks=false",
                        "fetch",
                        "--depth",
                        "1",
                        "origin",
                        b,
                    ],
                    &git_env,
                    Some(working_dir),
                    BUILD_TIMEOUT,
                )
                .await?
        } else {
            executor
                .run_with_env(
                    AllowedBinary::Git,
                    &[
                        "-c",
                        "protocol.file.allow=never",
                        "-c",
                        "protocol.ext.allow=never",
                        "-c",
                        "core.symlinks=false",
                        "fetch",
                        "--depth",
                        "1",
                        "origin",
                        "HEAD",
                    ],
                    &git_env,
                    Some(working_dir),
                    BUILD_TIMEOUT,
                )
                .await?
        };
        if !fetch_out.success && branch_opt.is_some() {
            if let Ok(fb) = executor
                .run_with_env(
                    AllowedBinary::Git,
                    &[
                        "-c",
                        "protocol.file.allow=never",
                        "-c",
                        "protocol.ext.allow=never",
                        "-c",
                        "core.symlinks=false",
                        "fetch",
                        "--depth",
                        "1",
                        "origin",
                        "HEAD",
                    ],
                    &git_env,
                    Some(working_dir),
                    BUILD_TIMEOUT,
                )
                .await
            {
                if fb.success {
                    fetch_out = fb;
                }
            }
        }
        if !fetch_out.success {
            return Err(PanelError::CommandFailed {
                binary: "git",
                exit_code: fetch_out.exit_code,
                stderr: format!(
                    "git fetch failed for '{safe_repo}': {}",
                    fetch_out.stderr.trim()
                ),
            });
        }
        // Remove FerrousPanel-generated placeholder index file if present so untracked index.html never shadows index.php
        for cand in ["index.html", "index.php"] {
            let p = working_dir.join(cand);
            if let Ok(raw) = std::fs::read_to_string(&p) {
                if raw.contains("FerrousPanel") || raw.contains("Ferrous Edge") {
                    let _ = std::fs::remove_file(&p);
                }
            }
        }
        let checkout_branch = branch_opt.as_deref().unwrap_or("main");
        let checkout_out = executor
            .run_with_env(
                AllowedBinary::Git,
                &[
                    "-c",
                    "protocol.file.allow=never",
                    "-c",
                    "protocol.ext.allow=never",
                    "-c",
                    "core.symlinks=false",
                    "checkout",
                    "-B",
                    checkout_branch,
                    "FETCH_HEAD",
                ],
                &git_env,
                Some(working_dir),
                SYSTEMD_TIMEOUT,
            )
            .await?;
        if !checkout_out.success {
            let reset_out = executor
                .run_with_env(
                    AllowedBinary::Git,
                    &[
                        "-c",
                        "protocol.file.allow=never",
                        "-c",
                        "protocol.ext.allow=never",
                        "-c",
                        "core.symlinks=false",
                        "reset",
                        "--hard",
                        "FETCH_HEAD",
                    ],
                    &git_env,
                    Some(working_dir),
                    SYSTEMD_TIMEOUT,
                )
                .await?;
            if !reset_out.success {
                return Err(PanelError::CommandFailed {
                    binary: "git",
                    exit_code: reset_out.exit_code,
                    stderr: reset_out.stderr,
                });
            }
        }
    }

    let effective_branch = branch_opt.unwrap_or_else(|| "main".to_string());
    Ok((
        safe_repo.clone(),
        effective_branch.clone(),
        format!(
            "[{}] Cloned repository {safe_repo} (branch '{effective_branch}')",
            Utc::now().to_rfc3339()
        ),
    ))
}

fn map_site_rules_to_spec(
    spec: &mut SiteSpec,
    redirects: Option<&[crate::api::contract::RedirectRuleItem]>,
    hotlink: Option<&crate::api::contract::HotlinkProtectionConfig>,
    directory_auth: Option<&[crate::api::contract::DirectoryPrivacyItem]>,
) {
    if let Some(rules) = redirects {
        spec.redirects = rules
            .iter()
            .map(|r| SiteRedirectRule {
                source_path: r.source_path.clone(),
                target_url: r.target_url.clone(),
                status_code: r.redirect_type.trim().parse::<u16>().unwrap_or(301),
                keep_query: r.keep_query,
                enabled: r.enabled,
            })
            .collect();
    }
    if let Some(hl) = hotlink {
        spec.hotlink_protection = Some(SiteHotlinkProtection {
            enabled: hl.enabled,
            protected_extensions: hl.protected_extensions.clone(),
            allowed_domains: hl.allowed_domains.clone(),
            block_empty_referer: hl.block_empty_referer,
        });
    }
    if let Some(auths) = directory_auth {
        spec.directory_auth = auths
            .iter()
            .map(|a| SiteDirectoryAuth {
                path: a.path.clone(),
                label: a.label.clone(),
                username: a.username.clone(),
                password: a.password.clone(),
                enabled: a.enabled,
            })
            .collect();
    }
}

#[derive(Debug, Clone, Default)]
pub struct SystemdRuntimeMetrics {
    pub active: bool,
    pub sub_state: String,
    pub pid: Option<u32>,
    pub memory_used_mb: u64,
}

/// Parses `systemctl show <unit> --property=ActiveState,SubState,MainPID,MemoryCurrent`.
#[must_use]
pub fn parse_systemd_metrics(stdout: &str) -> SystemdRuntimeMetrics {
    let mut metrics = SystemdRuntimeMetrics::default();
    for line in stdout.lines() {
        if let Some((k, v)) = line.split_once('=') {
            let val = v.trim();
            match k.trim() {
                "ActiveState" => metrics.active = val == "active",
                "SubState" => metrics.sub_state = val.to_string(),
                "MainPID" => {
                    if let Ok(pid) = val.parse::<u32>() {
                        if pid > 0 {
                            metrics.pid = Some(pid);
                        }
                    }
                }
                "MemoryCurrent" => {
                    if let Ok(bytes) = val.parse::<u64>() {
                        // systemd prints 18446744073709551615 or `[not set]` when accounting is unavailable
                        if bytes < (1u64 << 60) {
                            metrics.memory_used_mb = bytes / (1024 * 1024);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    metrics
}

fn dir_size_mb(root: &Path) -> f64 {
    if !root.is_dir() {
        return 0.0;
    }
    let mut total_bytes: u64 = 0;
    let mut stack = vec![root.to_path_buf()];
    let mut visited = 0usize;
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            visited += 1;
            if visited > 10_000 {
                return ((total_bytes as f64 / (1024.0 * 1024.0)) * 100.0).round() / 100.0;
            }
            let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_file() {
                total_bytes = total_bytes.saturating_add(meta.len());
            } else if meta.is_dir() {
                stack.push(entry.path());
            }
        }
    }
    ((total_bytes as f64 / (1024.0 * 1024.0)) * 100.0).round() / 100.0
}

fn php_fpm_from_tag(tag: Option<PhpVersionTag>) -> PhpFpmVersion {
    match tag {
        Some(PhpVersionTag::V84) => PhpFpmVersion::V84,
        Some(PhpVersionTag::V82) => PhpFpmVersion::V82,
        Some(PhpVersionTag::V81) => PhpFpmVersion::V81,
        Some(PhpVersionTag::V74) => PhpFpmVersion::V74,
        Some(PhpVersionTag::V83) | Some(PhpVersionTag::None) | None => PhpFpmVersion::V83,
    }
}

fn php_tag_from_fpm(ver: PhpFpmVersion) -> PhpVersionTag {
    match ver {
        PhpFpmVersion::V84 => PhpVersionTag::V84,
        PhpFpmVersion::V83 => PhpVersionTag::V83,
        PhpFpmVersion::V82 => PhpVersionTag::V82,
        PhpFpmVersion::V81 => PhpVersionTag::V81,
        PhpFpmVersion::V74 => PhpVersionTag::V74,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_site_spec_for_app(
    domain: Domain,
    aliases: Vec<Domain>,
    working_path: &Path,
    wwwroot: &Path,
    framework: WebsiteRuntimeType,
    php_version: PhpFpmVersion,
    internal_port: u16,
    ssl_enabled: bool,
    force_https: bool,
) -> Result<SiteSpec, PanelError> {
    let raw_rel = working_path
        .strip_prefix(wwwroot)
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| working_path.display().to_string());
    let root = WwwRootPath::under_root(wwwroot, &raw_rel)?;
    let mode = if is_static_runtime(framework) {
        SiteMode::StaticSpa {
            index_file: SafeFilename::parse("index.html")?,
            spa_fallback: true,
        }
    } else if is_php_runtime(framework) {
        SiteMode::PhpFpm {
            php_version,
            index_file: SafeFilename::parse("index.php")?,
        }
    } else {
        let port = Port::new(internal_port)?;
        let upstream = UpstreamTarget::new(UpstreamHost::parse("127.0.0.1")?, port);
        SiteMode::ReverseProxy { upstream }
    };

    Ok(SiteSpec {
        domain,
        aliases,
        root,
        mode,
        ssl_enabled,
        redirect_https: ssl_enabled && force_https,
        http3_quic: false,
        websocket_enabled: false,
        rate_limit_rps: 0,
        redirects: Vec::new(),
        hotlink_protection: None,
        directory_auth: Vec::new(),
    })
}

async fn query_unit_metrics(
    executor: &dyn CommandExecutor,
    unit_file: &str,
) -> Result<SystemdRuntimeMetrics, PanelError> {
    if !executor.is_binary_available(AllowedBinary::Systemctl) {
        return Ok(SystemdRuntimeMetrics::default());
    }
    let out = executor
        .run(
            AllowedBinary::Systemctl,
            &[
                "show",
                unit_file,
                "--property=ActiveState,SubState,MainPID,MemoryCurrent",
            ],
            SYSTEMD_TIMEOUT,
        )
        .await?;
    Ok(parse_systemd_metrics(&out.stdout))
}

fn dir_size_cache() -> &'static std::sync::Mutex<std::collections::HashMap<PathBuf, (std::time::Instant, f64)>> {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<PathBuf, (std::time::Instant, f64)>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

async fn cached_dir_size_mb(path: &Path) -> f64 {
    if let Ok(guard) = dir_size_cache().lock() {
        if let Some(&(ts, size)) = guard.get(path) {
            if ts.elapsed() < Duration::from_secs(60) {
                return size;
            }
        }
    }
    let owned = path.to_path_buf();
    let computed = tokio::task::spawn_blocking(move || dir_size_mb(&owned))
        .await
        .unwrap_or(0.0);
    if let Ok(mut guard) = dir_size_cache().lock() {
        if guard.len() > 256 {
            guard.clear();
        }
        guard.insert(path.to_path_buf(), (std::time::Instant::now(), computed));
    }
    computed
}

pub async fn enrich_app(
    app: ManagedApp,
    config: &Config,
    webserver: &WebServerManager,
) -> ManagedApp {
    enrich_app_with_engine_hint(app, config, webserver, None).await
}

async fn enrich_app_with_engine_hint(
    mut app: ManagedApp,
    config: &Config,
    webserver: &WebServerManager,
    precomputed_engine_active: Option<bool>,
) -> ManagedApp {
    let unit_to_query = if is_php_runtime(app.framework) {
        php_fpm_from_tag(app.php_version).systemd_unit().to_string()
    } else {
        app.systemd_unit.clone()
    };

    if !is_static_runtime(app.framework) && !unit_to_query.is_empty() {
        if let Ok(metrics) = query_unit_metrics(webserver.executor().as_ref(), &unit_to_query).await
        {
            app.pid = metrics.pid;
            app.memory_used_mb = metrics.memory_used_mb;
            app.status = if metrics.active {
                AppStatus::Running
            } else {
                AppStatus::Stopped
            };
        }
    } else if let Some(engine_active) = precomputed_engine_active {
        app.pid = None;
        app.memory_used_mb = 0;
        app.status = if engine_active {
            AppStatus::Running
        } else {
            AppStatus::Stopped
        };
    } else if let Ok(cfg) = webserver.store.load_config() {
        let engine_active = match cfg.frontend_engine {
            EngineKind::Nginx => webserver.nginx.status().await.map(|s| s.active).unwrap_or(false),
            EngineKind::Ferrousx => webserver
                .ferrousx
                .status()
                .await
                .map(|s| s.active)
                .unwrap_or(false),
        };
        app.pid = None;
        app.memory_used_mb = 0;
        app.status = if engine_active {
            AppStatus::Running
        } else {
            AppStatus::Stopped
        };
    }

    if let Ok(safe_dir) = SafePath::under_root(&config.wwwroot, &app.working_dir) {
        app.disk_used_mb = cached_dir_size_mb(safe_dir.as_path()).await;
    }

    if let Ok(domain) = Domain::parse(&app.domain) {
        if let Ok(ssl) = webserver.ssl.read_cert_status(&domain).await {
            app.ssl_enabled = app.ssl_enabled && ssl.present;
            let provider_tag = ssl.provider.as_deref().unwrap_or("");
            app.ssl_issuer = if provider_tag == "Self-Signed" {
                "Self-Signed (OpenSSL)".to_string()
            } else {
                ssl.issuer.unwrap_or_else(|| {
                    if ssl.present {
                        "Let's Encrypt".to_string()
                    } else {
                        "None".to_string()
                    }
                })
            };
            app.ssl_expiry_days = match ssl.status {
                SslCertState::Missing => 0,
                _ => ssl.days_remaining.unwrap_or(0),
            };
        }
    }

    app.env_vars = mask_secret_env_vars(&app.env_vars);
    app
}

pub async fn list_apps(
    store: &ModuleStore,
    config: &Config,
    webserver: &WebServerManager,
) -> Result<Vec<ManagedApp>, PanelError> {
    let raw = store.list_apps()?;
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let engine_active = match webserver.store.load_config() {
        Ok(cfg) => Some(match cfg.frontend_engine {
            EngineKind::Nginx => webserver.nginx.status().await.map(|s| s.active).unwrap_or(false),
            EngineKind::Ferrousx => webserver
                .ferrousx
                .status()
                .await
                .map(|s| s.active)
                .unwrap_or(false),
        }),
        Err(_) => None,
    };

    let mut unit_cache: std::collections::HashMap<String, SystemdRuntimeMetrics> =
        std::collections::HashMap::new();
    let mut enriched = Vec::with_capacity(raw.len());
    for mut app in raw {
        let unit_to_query = if is_php_runtime(app.framework) {
            php_fpm_from_tag(app.php_version).systemd_unit().to_string()
        } else {
            app.systemd_unit.clone()
        };
        if !is_static_runtime(app.framework) && !unit_to_query.is_empty() {
            let metrics = if let Some(m) = unit_cache.get(&unit_to_query) {
                Some(m.clone())
            } else if let Ok(m) =
                query_unit_metrics(webserver.executor().as_ref(), &unit_to_query).await
            {
                unit_cache.insert(unit_to_query.clone(), m.clone());
                Some(m)
            } else {
                None
            };
            if let Some(m) = metrics {
                app.pid = m.pid;
                app.memory_used_mb = m.memory_used_mb;
                app.status = if m.active {
                    AppStatus::Running
                } else {
                    AppStatus::Stopped
                };
            }
        } else if let Some(active) = engine_active {
            app.pid = None;
            app.memory_used_mb = 0;
            app.status = if active {
                AppStatus::Running
            } else {
                AppStatus::Stopped
            };
        }

        if let Ok(safe_dir) = SafePath::under_root(&config.wwwroot, &app.working_dir) {
            app.disk_used_mb = cached_dir_size_mb(safe_dir.as_path()).await;
        }

        if let Ok(domain) = Domain::parse(&app.domain) {
            if let Ok(ssl) = webserver.ssl.read_cert_status(&domain).await {
                app.ssl_enabled = app.ssl_enabled && ssl.present;
                let provider_tag = ssl.provider.as_deref().unwrap_or("");
                app.ssl_issuer = if provider_tag == "Self-Signed" {
                    "Self-Signed (OpenSSL)".to_string()
                } else {
                    ssl.issuer.unwrap_or_else(|| {
                        if ssl.present {
                            "Let's Encrypt".to_string()
                        } else {
                            "None".to_string()
                        }
                    })
                };
                app.ssl_expiry_days = match ssl.status {
                    SslCertState::Missing => 0,
                    _ => ssl.days_remaining.unwrap_or(0),
                };
            }
        }
        app.env_vars = mask_secret_env_vars(&app.env_vars);
        enriched.push(app);
    }
    Ok(enriched)
}

fn generate_app_db_password() -> Result<String, PanelError> {
    use rand::RngCore;
    let mut bytes = [0u8; 16];
    rand::rngs::OsRng.try_fill_bytes(&mut bytes).map_err(|e| {
        PanelError::Internal(format!("Failed to generate CSPRNG database password: {e}"))
    })?;
    let mut s = String::with_capacity(32);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02x}");
    }
    Ok(s)
}

fn derive_db_identifier_from_domain(domain: &str, prefix: &str) -> String {
    let mut slug = String::with_capacity(domain.len());
    for ch in domain.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
        } else if !slug.ends_with('_') {
            slug.push('_');
        }
    }
    let trimmed = slug.trim_matches('_');
    let base = if trimmed.is_empty() { "app" } else { trimmed };
    let combined = format!("{prefix}_{base}");
    combined.chars().take(28).collect()
}

fn resolve_and_validate_internal_port(
    framework: WebsiteRuntimeType,
    requested_port: u16,
    existing_apps: &[ManagedApp],
    panel_port: u16,
) -> Result<u16, PanelError> {
    if is_static_runtime(framework) || is_php_runtime(framework) {
        return Ok(requested_port);
    }

    let reserved = [
        22u16, 25, 53, 80, 443, 888, 3306, 5432, 18889, 18890, panel_port,
    ];

    if requested_port == 0 {
        let (range_start, range_end) = if is_js_ssr_runtime(framework) {
            (3001u16, 3999u16)
        } else if is_python_runtime(framework) {
            (8001u16, 8079u16)
        } else {
            (8081u16, 8999u16)
        };
        for cand in range_start..=range_end {
            if reserved.contains(&cand) {
                continue;
            }
            if existing_apps.iter().any(|a| {
                !is_static_runtime(a.framework)
                    && !is_php_runtime(a.framework)
                    && a.internal_port == cand
            }) {
                continue;
            }
            if std::net::TcpListener::bind(("127.0.0.1", cand)).is_ok() {
                return Ok(cand);
            }
        }
        return Err(PanelError::Conflict(
            "no free internal loopback port available in automatic range".to_string(),
        ));
    }

    if reserved.contains(&requested_port) {
        return Err(PanelError::Validation(format!(
            "internalPort {requested_port} is reserved by system/panel services; choose an application port such as 3001..9999"
        )));
    }

    let _ = Port::new(requested_port)?;

    if !is_pure_reverse_proxy(framework) {
        if let Some(conflict) = existing_apps
            .iter()
            .find(|a| !a.systemd_unit.is_empty() && a.internal_port == requested_port)
        {
            return Err(PanelError::Conflict(format!(
                "internalPort {requested_port} is already used by website '{}' ({})",
                conflict.domain, conflict.id
            )));
        }
    }

    Ok(requested_port)
}

fn unique_app_id_for_domain(domain: &Domain, existing_apps: &[ManagedApp]) -> String {
    let base = format!("app-{}", domain.as_str().replace('.', "-"));
    if !existing_apps.iter().any(|a| a.id == base) {
        return base;
    }
    let mut hash: u32 = 2_166_136_261;
    for b in domain.as_str().as_bytes() {
        hash ^= u32::from(*b);
        hash = hash.wrapping_mul(16_777_619);
    }
    format!("{base}-{:04x}", hash & 0xffff)
}

pub async fn deploy_app(
    req: DeployWebsiteRequest,
    store: &ModuleStore,
    config: &Config,
    webserver: &WebServerManager,
) -> Result<ManagedApp, PanelError> {
    let domain = Domain::parse(&req.domain)?;
    let mut parsed_aliases = Vec::with_capacity(req.aliases.len());
    for a in &req.aliases {
        let t = a.trim();
        if !t.is_empty() {
            let parsed = Domain::parse(t)?;
            if parsed.as_str() != domain.as_str()
                && !parsed_aliases
                    .iter()
                    .any(|d: &Domain| d.as_str() == parsed.as_str())
            {
                parsed_aliases.push(parsed);
            }
        }
    }

    let existing_apps = store.list_apps()?;
    if existing_apps
        .iter()
        .any(|a| a.domain.eq_ignore_ascii_case(domain.as_str()))
    {
        return Err(PanelError::Conflict(format!(
            "domain '{}' is already configured on this server",
            domain.as_str()
        )));
    }

    let effective_port = resolve_and_validate_internal_port(
        req.framework,
        req.internal_port,
        &existing_apps,
        config.port,
    )?;
    let id = unique_app_id_for_domain(&domain, &existing_apps);

    let raw_working = if req.working_dir.trim().is_empty() {
        config.wwwroot.join(domain.as_str()).display().to_string()
    } else {
        req.working_dir.clone()
    };
    let safe_working = SafePath::under_root(&config.wwwroot, &raw_working)?;
    std::fs::create_dir_all(safe_working.as_path())?;

    let effective_system_user: Option<String> = match req
        .system_user
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => {
            let parsed = crate::system::validate::SafeLinuxUser::parse(raw)?;
            if parsed.as_str().eq_ignore_ascii_case("root") {
                return Err(PanelError::Forbidden(
                    "running a site daemon as root is forbidden".to_string(),
                ));
            }
            Some(parsed.as_str().to_string())
        }
        None => None,
    };

    let mut clean_envs: Vec<(String, String)> = Vec::new();
    for ev in &req.extra_env_vars {
        let (k, v) = validate_env_var(ev)?;
        clean_envs.push((k, v));
    }
    let app_name = if req.name.trim().is_empty() {
        domain.as_str().to_string()
    } else {
        req.name.trim().to_string()
    };

    let preferred_engine = req.web_server_engine.map(|e| match e {
        WebServerEngineType::FerrousX => EngineKind::Ferrousx,
        WebServerEngineType::Nginx => EngineKind::Nginx,
    });

    let mut initial_logs = Vec::new();
    let trimmed_repo = req.git_repo_url.trim();
    let mut normalized_repo_url = trimmed_repo.to_string();
    let mut normalized_branch_name = req.git_branch.trim().to_string();
    if !trimmed_repo.is_empty()
        && (config.is_production()
            || webserver
                .executor()
                .is_binary_available(AllowedBinary::Git))
    {
        let (clean_url, clean_branch, git_log) = clone_or_sync_git_repository(
            webserver.executor().as_ref(),
            safe_working.as_path(),
            trimmed_repo,
            &req.git_branch,
            config.is_production(),
        )
        .await?;
        normalized_repo_url = clean_url;
        if clean_branch != "default" && clean_branch != "HEAD" {
            normalized_branch_name = clean_branch;
        }
        initial_logs.push(git_log);
    }

    if !req.build_script.trim().is_empty() {
        let _ = translate_zero_node_build_command(&req.build_script)?;
    }

    // Run Zero-Node.js JS/TS/CSS (incl. monorepo run_sub_dir & PHP+Vite/Tailwind) or native Rust Cargo build.
    let build_outcome = run_zero_node_js_css_build(
        safe_working.as_path(),
        &req.run_sub_dir,
        req.framework,
        &req.build_script,
        &clean_envs,
        config,
        webserver.executor().as_ref(),
    )
    .await;
    initial_logs.extend(build_outcome.logs);
    if effective_system_user.is_none() {
        ensure_wwwroot_ownership(
            safe_working.as_path(),
            config,
            webserver.executor().as_ref(),
        )
        .await;
    }

    let effective_doc_root =
        resolve_effective_doc_root(safe_working.as_path(), &req.run_sub_dir, req.framework);
    if trimmed_repo.is_empty() && (is_static_runtime(req.framework) || is_php_runtime(req.framework)) {
        let runtime_label = serde_json::to_value(req.framework)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_else(|| "Pure-Rust Edge".to_string());
        crate::modules::default_pages::ensure_new_site_welcome_index(
            &effective_doc_root,
            domain.as_str(),
            &runtime_label,
            is_php_runtime(req.framework),
        );
        ensure_wwwroot_ownership(
            safe_working.as_path(),
            config,
            webserver.executor().as_ref(),
        )
        .await;
    }

    let resolved_php_fpm = if is_php_runtime(req.framework) && config.is_production() {
        PhpFpmVersion::resolve_active_or_start(webserver.executor().as_ref()).await?
    } else {
        PhpFpmVersion::V83
    };

    // Provision optional database BEFORE starting the systemd daemon so DATABASE_URL / DB_* env vars are live!
    let mut linked_db_name = None;
    if req.create_database {
        let final_db_name = if req.db_name.trim().is_empty() {
            derive_db_identifier_from_domain(domain.as_str(), "db")
        } else {
            req.db_name.trim().to_string()
        };
        let final_db_engine = if req.db_engine.trim().is_empty() {
            "MariaDB 11.4".to_string()
        } else {
            req.db_engine.trim().to_string()
        };
        let is_sqlite_engine = final_db_engine.to_ascii_lowercase().contains("sqlite");
        let is_pg_engine = final_db_engine.to_ascii_lowercase().contains("postgre");
        let final_db_user = if is_sqlite_engine {
            "sqlite".to_string()
        } else if req.db_user.trim().is_empty() {
            derive_db_identifier_from_domain(domain.as_str(), "u")
        } else {
            req.db_user.trim().to_string()
        };
        let final_db_pass = if is_sqlite_engine {
            String::new()
        } else if req.db_password.trim().is_empty() {
            generate_app_db_password()?
        } else {
            req.db_password.clone()
        };

        crate::modules::databases::create_database(
            store,
            webserver.executor().as_ref(),
            &final_db_name,
            &final_db_engine,
            &final_db_user,
            Some(&final_db_pass),
            "",
            &id,
        )
        .await?;

        linked_db_name = Some(final_db_name.clone());
        if is_sqlite_engine {
            let sqlite_path = config
                .data_dir
                .join("sqlite")
                .join(format!("{final_db_name}.sqlite3"));
            clean_envs.push(("DB_CONNECTION".to_string(), "sqlite".to_string()));
            clean_envs.push((
                "DATABASE_URL".to_string(),
                format!("sqlite://{}", sqlite_path.display()),
            ));
        } else {
            let db_port = if is_pg_engine { "5432" } else { "3306" };
            let scheme = if is_pg_engine { "postgres" } else { "mysql" };
            clean_envs.push(("DB_HOST".to_string(), "127.0.0.1".to_string()));
            clean_envs.push(("DB_PORT".to_string(), db_port.to_string()));
            clean_envs.push(("DB_DATABASE".to_string(), final_db_name.clone()));
            clean_envs.push(("DB_USERNAME".to_string(), final_db_user.clone()));
            clean_envs.push(("DB_PASSWORD".to_string(), final_db_pass.clone()));
            clean_envs.push((
                "DATABASE_URL".to_string(),
                format!("{scheme}://{final_db_user}:{final_db_pass}@127.0.0.1:{db_port}/{final_db_name}"),
            ));
        }

        if config.is_production() && is_pg_engine {
            let _ = crate::modules::databases::ensure_pgadmin_sso_postgres_account(
                webserver.executor().as_ref(),
                "ferrous-pgadmin",
            )
            .await;
            if !Path::new("/var/lib/pgadmin/venv/bin/gunicorn").is_file() {
                let bg_exec = std::sync::Arc::clone(webserver.executor());
                tokio::spawn(async move {
                    let _ = crate::pma_web::install_or_repair_official_pgadmin(bg_exec.as_ref()).await;
                });
            }
        }
    }

    let daemon_working_dir = resolve_project_source_dir(safe_working.as_path(), &req.run_sub_dir);

    let mut systemd_unit = String::new();
    let mut effective_exec_command = req.exec_command.clone();
    if !is_static_runtime(req.framework)
        && !is_php_runtime(req.framework)
        && !is_pure_reverse_proxy(req.framework)
    {
        if trimmed_repo.is_empty()
            && is_js_ssr_runtime(req.framework)
            && (req.exec_command.trim().is_empty() || req.exec_command.trim() == "/usr/bin/env")
        {
            if let Some(placeholder_note) = scaffold_zero_node_placeholder_if_empty(
                &daemon_working_dir,
                domain.as_str(),
                req.framework,
                effective_port,
            )? {
                initial_logs.push(format!("[{}] {placeholder_note}", Utc::now().to_rfc3339()));
                ensure_wwwroot_ownership(
                    safe_working.as_path(),
                    config,
                    webserver.executor().as_ref(),
                )
                .await;
            }
        }
        if is_js_ssr_runtime(req.framework)
            && webserver
                .executor()
                .is_binary_available(AllowedBinary::Bun)
        {
            let shim_dir = resolve_zero_node_shim_dir(config);
            let _ = ensure_zero_node_compat_shims(&shim_dir, Path::new(&bun_binary_path()));
        }
        let (normalized_exec, rewrite_note) = normalize_zero_node_exec_command(
            req.framework,
            &req.exec_command,
            &daemon_working_dir,
            effective_port,
        );
        if let Some(note) = rewrite_note {
            initial_logs.push(format!("[{}] {note}", Utc::now().to_rfc3339()));
        }
        let exec_start = validate_exec_start(&normalized_exec)?;
        effective_exec_command = exec_start.clone();
        ensure_default_js_envs(req.framework, effective_port, &mut clean_envs);
        let unit = unit_name_for_domain(&domain)?;
        let unit_file = unit.unit_file_name();
        let unit_path = config.systemd_unit_dir.join(&unit_file);
        let env_file_path = write_app_env_file(config, &unit, &clean_envs)?;
        let unit_content = render_systemd_unit_for_user(
            &app_name,
            &domain,
            &daemon_working_dir,
            &exec_start,
            req.memory_limit_mb,
            &clean_envs,
            Some(&env_file_path),
            effective_system_user.as_deref(),
        );
        atomic_write_file(&unit_path, unit_content.as_bytes(), 0o644)?;

        let executor = webserver.executor();
        let reload_res = executor
            .run(AllowedBinary::Systemctl, &["daemon-reload"], SYSTEMD_TIMEOUT)
            .await;
        let reload_out = match reload_res {
            Ok(out) => out,
            Err(err) => {
                let _ = std::fs::remove_file(&unit_path);
                return Err(err);
            }
        };
        if !reload_out.success {
            let _ = std::fs::remove_file(&unit_path);
            return Err(PanelError::CommandFailed {
                binary: "systemctl",
                exit_code: reload_out.exit_code,
                stderr: reload_out.stderr,
            });
        }

        let start_out = executor
            .run(
                AllowedBinary::Systemctl,
                &["enable", "--now", &unit_file],
                SYSTEMD_TIMEOUT,
            )
            .await;
        match start_out {
            Ok(out) if out.success => {
                if config.is_production() {
                    if let Err(err) = verify_unit_active_or_journal(executor.as_ref(), &unit_file).await {
                        let _ = executor
                            .run(AllowedBinary::Systemctl, &["disable", "--now", &unit_file], SYSTEMD_TIMEOUT)
                            .await;
                        let _ = std::fs::remove_file(&unit_path);
                        let _ = executor
                            .run(AllowedBinary::Systemctl, &["daemon-reload"], SYSTEMD_TIMEOUT)
                            .await;
                        return Err(err);
                    }
                }
            }
            Ok(out) => {
                let _ = std::fs::remove_file(&unit_path);
                let _ = executor
                    .run(AllowedBinary::Systemctl, &["daemon-reload"], SYSTEMD_TIMEOUT)
                    .await;
                return Err(PanelError::CommandFailed {
                    binary: "systemctl",
                    exit_code: out.exit_code,
                    stderr: out.stderr,
                });
            }
            Err(err) => {
                let _ = std::fs::remove_file(&unit_path);
                return Err(err);
            }
        }
        systemd_unit = unit_file;
    }

    // Build and apply web server site configuration (validates nginx -t / ferrousx-bin --check-config).
    // Never write ssl_certificate directives before the real PEM files exist on disk (prevents `nginx -t` failure).
    let existing_cert_status = webserver.ssl.read_cert_status(&domain).await.ok();
    let cert_ready = existing_cert_status
        .as_ref()
        .map(|s| s.present)
        .unwrap_or_else(|| {
            webserver
                .ssl
                .site_cert_paths(&domain)
                .map(|(cert, key)| cert.is_file() && key.is_file())
                .unwrap_or(false)
        });
    let cert_needs_trusted_upgrade = !cert_ready
        || existing_cert_status
            .as_ref()
            .map(|s| {
                s.provider.as_deref() == Some("Self-Signed")
                    || matches!(s.status, SslCertState::Missing | SslCertState::Expired)
            })
            .unwrap_or(false);
    let mut effective_ssl = req.ssl_enabled && cert_ready;
    let mut effective_force_https = false;
    let mut spec = build_site_spec_for_app(
        domain.clone(),
        parsed_aliases.clone(),
        &effective_doc_root,
        &config.wwwroot,
        req.framework,
        resolved_php_fpm,
        effective_port,
        effective_ssl,
        false,
    )?;
    spec.http3_quic = req.http3_quic;
    spec.websocket_enabled = req.websocket_enabled;
    spec.rate_limit_rps = req.rate_limit_rps;
    let mut rendered = match webserver
        .upsert_and_apply_site(&spec, preferred_engine)
        .await
    {
        Ok(r) => r,
        Err(err) => {
            if !systemd_unit.is_empty() {
                let unit_path = config.systemd_unit_dir.join(&systemd_unit);
                let _ = webserver
                    .executor()
                    .run(
                        AllowedBinary::Systemctl,
                        &["disable", "--now", &systemd_unit],
                        SYSTEMD_TIMEOUT,
                    )
                    .await;
                let _ = std::fs::remove_file(&unit_path);
                let _ = webserver
                    .executor()
                    .run(AllowedBinary::Systemctl, &["daemon-reload"], SYSTEMD_TIMEOUT)
                    .await;
            }
            return Err(err);
        }
    };
    if req.ssl_enabled && cert_needs_trusted_upgrade {
        let mut issued_le = false;
        if config.is_production() {
            let _ = webserver.ssl.ensure_acme_webroot_permissions();
            let _ = webserver.reload_or_start_configured_engine().await;
            ensure_ssl_firewall_ports(config, webserver).await;
        }
        if config.is_production()
            || webserver
                .executor()
                .is_binary_available(AllowedBinary::Certbot)
        {
            match webserver
                .ssl
                .issue_or_renew_letsencrypt_with_options(
                    &domain,
                    &parsed_aliases,
                    None,
                    config.is_production(),
                    false,
                    false,
                )
                .await
            {
                Ok(status) if status.present => {
                    let is_self_signed = status.provider.as_deref() == Some("Self-Signed");
                    spec.ssl_enabled = true;
                    spec.redirect_https = !is_self_signed;
                    if let Ok(ssl_rendered) = webserver
                        .upsert_and_apply_site(&spec, preferred_engine)
                        .await
                    {
                        rendered = ssl_rendered;
                        effective_ssl = true;
                        effective_force_https = !is_self_signed;
                        issued_le = !is_self_signed;
                        initial_logs.push(format!(
                            "[{}] Issued Let's Encrypt certificate and enabled HTTPS for {}",
                            Utc::now().to_rfc3339(),
                            domain.as_str()
                        ));
                    }
                }
                Ok(_) => {
                    initial_logs.push(format!(
                        "[{}] Let's Encrypt pending for {} (falling back to Self-Signed HTTPS so port 443 works immediately)",
                        Utc::now().to_rfc3339(),
                        domain.as_str()
                    ));
                }
                Err(err) => {
                    initial_logs.push(format!(
                        "[{}] Let's Encrypt issuance skipped ({err}); falling back to Self-Signed HTTPS so port 443 works immediately",
                        Utc::now().to_rfc3339()
                    ));
                }
            }
        }
        if !issued_le
            && !effective_ssl
            && config.is_production()
            && webserver
                .executor()
                .is_binary_available(AllowedBinary::OpenSsl)
        {
            if let Ok(self_status) = webserver
                .ssl
                .issue_self_signed(&domain, &parsed_aliases, 3650)
                .await
            {
                if self_status.present {
                    spec.ssl_enabled = true;
                    spec.redirect_https = false;
                    if let Ok(ssl_rendered) = webserver
                        .upsert_and_apply_site(&spec, preferred_engine)
                        .await
                    {
                        rendered = ssl_rendered;
                        effective_ssl = true;
                        initial_logs.push(format!(
                            "[{}] Enabled HTTPS on port 443 with OpenSSL X.509 certificate for {} (re-run Let's Encrypt once DNS points directly to VPS)",
                            Utc::now().to_rfc3339(),
                            domain.as_str()
                        ));
                    }
                }
            }
        }
    }

    let persisted_envs: Vec<EnvVar> = clean_envs
        .into_iter()
        .map(|(key, value)| EnvVar { key, value })
        .collect();
    let runtime_ver = if is_php_runtime(req.framework) {
        resolved_php_fpm.version_str().to_string()
    } else {
        String::new()
    };

    let app = ManagedApp {
        id: id.clone(),
        name: app_name,
        framework: req.framework,
        web_server_engine: Some(match rendered.engine {
            EngineKind::Ferrousx => WebServerEngineType::FerrousX,
            EngineKind::Nginx => WebServerEngineType::Nginx,
        }),
        runtime_version: runtime_ver,
        domain: domain.as_str().to_string(),
        aliases: parsed_aliases.iter().map(|d| d.as_str().to_string()).collect(),
        internal_port: effective_port,
        working_dir: safe_working.as_path().display().to_string(),
        run_sub_dir: req.run_sub_dir,
        exec_command: effective_exec_command,
        workers: req.workers,
        memory_limit_mb: req.memory_limit_mb,
        memory_used_mb: 0,
        cpu_percent: 0.0,
        pid: None,
        status: AppStatus::Stopped,
        ssl_enabled: effective_ssl,
        ssl_issuer: "None".to_string(),
        ssl_expiry_days: 0,
        force_https: effective_force_https,
        http3_quic: req.http3_quic,
        websocket_enabled: req.websocket_enabled,
        rate_limit_rps: req.rate_limit_rps,
        requests_per_sec: 0,
        p99_latency_ms: 0.0,
        uptime_seconds: 0,
        disk_used_mb: 0.0,
        disk_quota_mb: 10240,
        traffic_month_gb: 0.0,
        linked_db_name,
        ftp_username: if req.create_ftp && !req.ftp_user.trim().is_empty() {
            Some(req.ftp_user.trim().to_string())
        } else {
            None
        },
        backup_count: 0,
        git_repo_url: normalized_repo_url,
        git_branch: normalized_branch_name,
        build_script: req.build_script.trim().to_string(),
        last_deploy_commit: "HEAD".to_string(),
        last_deploy_time: Utc::now().to_rfc3339(),
        url_rewrite_preset: default_rewrite_preset(req.framework),
        url_rewrite_rules: rendered.content,
        php_version: if is_php_runtime(req.framework) {
            Some(php_tag_from_fpm(resolved_php_fpm))
        } else {
            None
        },
        redirects: None,
        hotlink_protection: None,
        directory_auth: None,
        env_vars: persisted_envs,
        logs: initial_logs,
        systemd_unit,
        nginx_vhost: rendered.config_path.display().to_string(),
        system_user: effective_system_user,
        cms_kind: req
            .cms_kind
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        setup_summary: None,
    };

    store.upsert_app(&app)?;
    Ok(enrich_app(app, config, webserver).await)
}

async fn sync_app_runtime_after_build(
    app: &mut ManagedApp,
    safe_working: &Path,
    config: &Config,
    webserver: &WebServerManager,
) -> Result<(), PanelError> {
    if is_static_runtime(app.framework) {
        if let Ok(domain) = Domain::parse(&app.domain) {
            let mut aliases = Vec::new();
            for a in &app.aliases {
                if let Ok(d) = Domain::parse(a) {
                    aliases.push(d);
                }
            }
            let effective_root =
                resolve_effective_doc_root(safe_working, &app.run_sub_dir, app.framework);
            if let Ok(mut spec) = build_site_spec_for_app(
                domain,
                aliases,
                &effective_root,
                &config.wwwroot,
                app.framework,
                php_fpm_from_tag(app.php_version),
                app.internal_port,
                app.ssl_enabled,
                app.force_https,
            ) {
                spec.http3_quic = app.http3_quic;
                spec.websocket_enabled = app.websocket_enabled;
                spec.rate_limit_rps = app.rate_limit_rps;
                map_site_rules_to_spec(
                    &mut spec,
                    app.redirects.as_deref(),
                    app.hotlink_protection.as_ref(),
                    app.directory_auth.as_deref(),
                );
                if let Ok(rendered) = webserver.upsert_and_apply_site(&spec, None).await {
                    app.url_rewrite_rules = rendered.content;
                    app.nginx_vhost = rendered.config_path.display().to_string();
                }
            }
        }
    }

    if !app.systemd_unit.is_empty() {
        let daemon_dir = resolve_project_source_dir(safe_working, &app.run_sub_dir);
        let (normalized_exec, rewrite_note) = normalize_zero_node_exec_command(
            app.framework,
            &app.exec_command,
            &daemon_dir,
            app.internal_port,
        );
        if let Some(note) = rewrite_note {
            app.logs
                .push(format!("[{}] {note}", Utc::now().to_rfc3339()));
        }
        let exec_start = validate_exec_start(&normalized_exec)?;
        app.exec_command = exec_start.clone();

        let service = ServiceName::parse(&app.systemd_unit)?;
        let unit_file = service.unit_file_name();
        let unit_path = config.systemd_unit_dir.join(&unit_file);
        let mut clean_envs: Vec<(String, String)> = app
            .env_vars
            .iter()
            .filter_map(|e| validate_env_var(e).ok())
            .collect();
        ensure_default_js_envs(app.framework, app.internal_port, &mut clean_envs);
        let env_file_path = write_app_env_file(config, &service, &clean_envs)?;
        if let Ok(domain) = Domain::parse(&app.domain) {
            let unit_content = render_systemd_unit_for_user(
                &app.name,
                &domain,
                &daemon_dir,
                &exec_start,
                app.memory_limit_mb,
                &clean_envs,
                Some(&env_file_path),
                app.system_user.as_deref(),
            );
            atomic_write_file(&unit_path, unit_content.as_bytes(), 0o644)?;
        }

        if webserver
            .executor()
            .is_binary_available(AllowedBinary::Systemctl)
        {
            let _ = webserver
                .executor()
                .run(AllowedBinary::Systemctl, &["daemon-reload"], SYSTEMD_TIMEOUT)
                .await;
            let restart_out = webserver
                .executor()
                .run(
                    AllowedBinary::Systemctl,
                    &["restart", &unit_file],
                    SYSTEMD_TIMEOUT,
                )
                .await?;
            if !restart_out.success {
                return Err(PanelError::CommandFailed {
                    binary: "systemctl",
                    exit_code: restart_out.exit_code,
                    stderr: restart_out.stderr,
                });
            }
            if config.is_production() {
                verify_unit_active_or_journal(webserver.executor().as_ref(), &unit_file).await?;
            }
        }
    }
    Ok(())
}

pub async fn inspect_app_zero_node(
    id: &str,
    store: &ModuleStore,
    config: &Config,
    webserver: &WebServerManager,
) -> Result<ZeroNodeSourceReport, PanelError> {
    let app = store
        .get_app(id)?
        .ok_or_else(|| PanelError::NotFound(format!("application '{id}' not found")))?;
    let safe_working = SafePath::under_root(&config.wwwroot, &app.working_dir)?;
    let source_dir = resolve_project_source_dir(safe_working.as_path(), &app.run_sub_dir);
    let effective_doc_root =
        resolve_effective_doc_root(safe_working.as_path(), &app.run_sub_dir, app.framework);
    let executor = webserver.executor();

    let bun_installed = executor.is_binary_available(AllowedBinary::Bun);
    let bun_path = if bun_installed {
        bun_binary_path()
    } else {
        String::new()
    };
    let tailwind_installed = executor.is_binary_available(AllowedBinary::TailwindCli);
    let deno_installed = executor.is_binary_available(AllowedBinary::Deno);
    let shim_dir = resolve_zero_node_shim_dir(config);
    if bun_installed && !zero_node_shims_present(&shim_dir) {
        let _ = ensure_zero_node_compat_shims(&shim_dir, Path::new(&bun_path));
    }
    let shims_active = bun_installed && zero_node_shims_present(&shim_dir);

    let pkg_info = parse_package_json_info(&source_dir);
    let has_package_json = pkg_info.is_some();
    let package_scripts: Vec<String> = pkg_info
        .as_ref()
        .map(|p| p.scripts.keys().cloned().collect())
        .unwrap_or_default();
    let has_deno_json =
        source_dir.join("deno.json").is_file() || source_dir.join("deno.jsonc").is_file();
    let tailwind_pair = find_tailwind_input_output(&source_dir);
    let has_tailwind_input = tailwind_pair.is_some();
    let raw_ts_entry = find_raw_ts_entry(&source_dir);
    let has_raw_ts_entry = raw_ts_entry.is_some();
    let detected_stack = detect_zero_node_stack(&source_dir, app.framework);

    let effective_build_command = if !app.build_script.trim().is_empty() {
        translate_zero_node_build_command(&app.build_script)
            .map(|(_, _, display)| {
                if has_package_json {
                    format!("bun install --no-progress && {display}")
                } else {
                    display
                }
            })
            .unwrap_or_else(|_| app.build_script.clone())
    } else if has_package_json {
        if package_scripts.iter().any(|s| s == "build") {
            "bun install --no-progress && bun --bun run build".to_string()
        } else {
            "bun install --no-progress".to_string()
        }
    } else if has_deno_json {
        "deno task build".to_string()
    } else if let Some((inp, out)) = &tailwind_pair {
        format!(
            "tailwindcss -i {} -o {} --minify",
            inp.display(),
            out.display()
        )
    } else if let Some(entry) = &raw_ts_entry {
        format!(
            "bun build {} --outdir {} --target=browser --minify",
            entry.display(),
            source_dir.join("dist").display()
        )
    } else if is_rust_runtime(app.framework) {
        "cargo build --release".to_string()
    } else {
        "Static files (no build step required)".to_string()
    };

    let effective_start_command = if is_static_runtime(app.framework) {
        format!(
            "Static files served directly from {}",
            effective_doc_root.display()
        )
    } else if is_php_runtime(app.framework) {
        "PHP-FPM fastcgi pool".to_string()
    } else if is_pure_reverse_proxy(app.framework) {
        format!("Reverse proxy -> 127.0.0.1:{}", app.internal_port)
    } else {
        let (norm, _) = normalize_zero_node_exec_command(
            app.framework,
            &app.exec_command,
            &source_dir,
            app.internal_port,
        );
        norm
    };

    let mut notes = Vec::new();
    if has_package_json && !bun_installed {
        notes.push(
            "Phát hiện package.json nhưng VPS chưa cài Bun. Bật 'Tự động cài Toolchain' hoặc cài Bun trong Kho phần mềm để build/chạy không cần Node.js."
                .to_string(),
        );
    }
    if has_tailwind_input && !tailwind_installed && !package_scripts.iter().any(|s| s == "build") {
        notes.push(
            "Phát hiện tệp Tailwind CSS input nhưng chưa cài Tailwind Standalone CLI (Rust Oxide)."
                .to_string(),
        );
    }
    if has_deno_json && !deno_installed {
        notes.push("Phát hiện deno.json nhưng chưa cài Deno 2.".to_string());
    }
    if shims_active {
        notes.push(format!(
            "Zero-Node compatibility shims (node/npm/npx/pnpm/yarn/bunx -> bun) đang hoạt động tại {}.",
            shim_dir.display()
        ));
    }
    if source_dir.join(ZERO_NODE_PLACEHOLDER_FILE).is_file() && !has_package_json && !has_deno_json
    {
        notes.push(
            "Website đang chạy trang khởi đầu Zero-Node; hãy tải mã nguồn vào Quản lý Tệp hoặc kéo từ Git rồi bấm Zero-Node Build & Deploy."
                .to_string(),
        );
    }

    let zero_node_ready = if has_package_json || is_js_ssr_runtime(app.framework) {
        if matches!(app.framework, WebsiteRuntimeType::Deno2) {
            deno_installed
        } else {
            bun_installed
        }
    } else if has_tailwind_input {
        tailwind_installed || bun_installed
    } else if has_raw_ts_entry {
        bun_installed
    } else {
        true
    };

    Ok(ZeroNodeSourceReport {
        app_id: app.id,
        domain: app.domain,
        framework: app.framework,
        zero_node_ready,
        bun_installed,
        bun_path,
        tailwind_installed,
        deno_installed,
        shims_active,
        shim_dir: shim_dir.display().to_string(),
        source_dir: source_dir.display().to_string(),
        effective_doc_root: effective_doc_root.display().to_string(),
        detected_stack,
        has_package_json,
        has_deno_json,
        has_tailwind_input,
        has_raw_ts_entry,
        package_scripts,
        configured_build_script: app.build_script,
        effective_build_command,
        effective_start_command,
        systemd_unit: app.systemd_unit,
        node_not_required: true,
        notes,
    })
}

pub async fn build_app_zero_node(
    id: &str,
    req: ZeroNodeBuildRequest,
    store: &ModuleStore,
    config: &Config,
    webserver: &WebServerManager,
) -> Result<ZeroNodeBuildResponse, PanelError> {
    let mut app = store
        .get_app(id)?
        .ok_or_else(|| PanelError::NotFound(format!("application '{id}' not found")))?;

    if let Some(ref sub) = req.run_sub_dir {
        let trimmed = sub.trim();
        if trimmed.contains("..") || trimmed.contains('\0') {
            return Err(PanelError::Validation(
                "runSubDir contains invalid path traversal sequence".to_string(),
            ));
        }
        app.run_sub_dir = trimmed.to_string();
    }
    if let Some(ref bs) = req.build_script {
        let trimmed = bs.trim();
        if !trimmed.is_empty() {
            let _ = translate_zero_node_build_command(trimmed)?;
        }
        app.build_script = trimmed.to_string();
    }
    if let Some(ref ec) = req.exec_command {
        let trimmed = ec.trim();
        if !trimmed.is_empty() {
            let _ = validate_exec_start(trimmed)?;
            app.exec_command = trimmed.to_string();
        }
    }

    let safe_working = SafePath::under_root(&config.wwwroot, &app.working_dir)?;
    let source_dir = resolve_project_source_dir(safe_working.as_path(), &app.run_sub_dir);
    let mut run_logs = Vec::new();

    if req.auto_install_toolchain && config.is_production() {
        let exec = webserver.executor().as_ref();
        let needs_bun = source_dir.join("package.json").is_file()
            || find_raw_ts_entry(&source_dir).is_some()
            || (is_js_ssr_runtime(app.framework)
                && !matches!(app.framework, WebsiteRuntimeType::Deno2));
        if needs_bun && !exec.is_binary_available(AllowedBinary::Bun) {
            run_logs.push(format!(
                "[{}] Auto-installing Bun (Zero-Node.js runtime & bundler)...",
                Utc::now().to_rfc3339()
            ));
            let _ = crate::modules::extended::software::software_package_action(
                store, config, exec, "pkg-bun", "install",
            )
            .await?;
        }
        if find_tailwind_input_output(&source_dir).is_some()
            && !exec.is_binary_available(AllowedBinary::TailwindCli)
        {
            run_logs.push(format!(
                "[{}] Auto-installing Tailwind CSS v4 Standalone CLI (Rust Oxide)...",
                Utc::now().to_rfc3339()
            ));
            let _ = crate::modules::extended::software::software_package_action(
                store,
                config,
                exec,
                "pkg-tailwindcss",
                "install",
            )
            .await?;
        }
        if (source_dir.join("deno.json").is_file()
            || source_dir.join("deno.jsonc").is_file()
            || matches!(app.framework, WebsiteRuntimeType::Deno2))
            && !exec.is_binary_available(AllowedBinary::Deno)
        {
            run_logs.push(format!(
                "[{}] Auto-installing Deno 2 standalone runtime...",
                Utc::now().to_rfc3339()
            ));
            let _ = crate::modules::extended::software::software_package_action(
                store, config, exec, "pkg-deno", "install",
            )
            .await?;
        }
    }

    let app_env_pairs: Vec<(String, String)> = app
        .env_vars
        .iter()
        .map(|e| (e.key.clone(), e.value.clone()))
        .collect();
    let outcome = run_zero_node_js_css_build(
        safe_working.as_path(),
        &app.run_sub_dir,
        app.framework,
        &app.build_script,
        &app_env_pairs,
        config,
        webserver.executor().as_ref(),
    )
    .await;
    run_logs.extend(outcome.logs);

    ensure_wwwroot_ownership(
        safe_working.as_path(),
        config,
        webserver.executor().as_ref(),
    )
    .await;

    if outcome.succeeded {
        sync_app_runtime_after_build(&mut app, safe_working.as_path(), config, webserver).await?;
        app.last_deploy_time = Utc::now().to_rfc3339();
        run_logs.push(format!(
            "[{}] Zero-Node.js build & runtime sync succeeded ({}, {} step(s), source={}).",
            app.last_deploy_time,
            outcome.detected_stack,
            outcome.ran_steps,
            outcome.source_dir.display()
        ));
    } else {
        run_logs.push(format!(
            "[{}] Zero-Node.js build finished with errors for {} ({}).",
            Utc::now().to_rfc3339(),
            app.domain,
            outcome.detected_stack
        ));
    }

    app.logs.extend(run_logs.clone());
    store.upsert_app(&app)?;

    let enriched = enrich_app(app, config, webserver).await;
    let report = inspect_app_zero_node(id, store, config, webserver).await?;
    Ok(ZeroNodeBuildResponse {
        success: outcome.succeeded,
        app: enriched,
        report,
        logs: run_logs,
    })
}

pub async fn app_action(
    id: &str,
    action: &str,
    store: &ModuleStore,
    config: &Config,
    webserver: &WebServerManager,
) -> Result<ManagedApp, PanelError> {
    let mut app = store
        .get_app(id)?
        .ok_or_else(|| PanelError::NotFound(format!("application '{id}' not found")))?;

    if !matches!(action, "start" | "stop" | "restart" | "rebuild") {
        return Err(PanelError::Validation(format!(
            "invalid app action '{action}'; must be start, stop, restart, or rebuild"
        )));
    }

    if action == "rebuild" {
        let safe_working = SafePath::under_root(&config.wwwroot, &app.working_dir)?;
        let app_env_pairs: Vec<(String, String)> = app
            .env_vars
            .iter()
            .map(|e| (e.key.clone(), e.value.clone()))
            .collect();
        let outcome = run_zero_node_js_css_build(
            safe_working.as_path(),
            &app.run_sub_dir,
            app.framework,
            &app.build_script,
            &app_env_pairs,
            config,
            webserver.executor().as_ref(),
        )
        .await;
        app.logs.extend(outcome.logs);
        ensure_wwwroot_ownership(
            safe_working.as_path(),
            config,
            webserver.executor().as_ref(),
        )
        .await;

        if !outcome.succeeded {
            store.upsert_app(&app)?;
            let last_err = app
                .logs
                .last()
                .cloned()
                .unwrap_or_else(|| "Zero-Node build failed".to_string());
            return Err(PanelError::Conflict(format!(
                "Zero-Node.js rebuild failed for {}: {last_err}",
                app.domain
            )));
        }

        sync_app_runtime_after_build(&mut app, safe_working.as_path(), config, webserver).await?;

        app.last_deploy_time = Utc::now().to_rfc3339();
        app.logs.push(format!(
            "[{}] Zero-Node.js rebuild pipeline completed for {} ({})",
            app.last_deploy_time, app.domain, outcome.detected_stack
        ));
        store.upsert_app(&app)?;
        return Ok(enrich_app(app, config, webserver).await);
    }

    if app.systemd_unit.is_empty() {
        return Err(PanelError::Conflict(format!(
            "application '{}' uses web server runtime directly and has no standalone systemd unit",
            app.domain
        )));
    }
    let service = ServiceName::parse(&app.systemd_unit)?;
    let unit_file = service.unit_file_name();
    let out = webserver
        .executor()
        .run(AllowedBinary::Systemctl, &[action, &unit_file], SYSTEMD_TIMEOUT)
        .await?;
    if !out.success {
        return Err(PanelError::CommandFailed {
            binary: "systemctl",
            exit_code: out.exit_code,
            stderr: out.stderr,
        });
    }
    if config.is_production() && matches!(action, "start" | "restart") {
        verify_unit_active_or_journal(webserver.executor().as_ref(), &unit_file).await?;
    }

    Ok(enrich_app(app, config, webserver).await)
}

pub async fn git_deploy_app(
    id: &str,
    store: &ModuleStore,
    config: &Config,
    webserver: &WebServerManager,
) -> Result<ManagedApp, PanelError> {
    let mut app = store
        .get_app(id)?
        .ok_or_else(|| PanelError::NotFound(format!("application '{id}' not found")))?;

    let safe_working = SafePath::under_root(&config.wwwroot, &app.working_dir)?;
    std::fs::create_dir_all(safe_working.as_path())?;

    let branch = app.git_branch.trim().to_string();

    if !app.git_repo_url.trim().is_empty() || safe_working.as_path().join(".git").exists() {
        if safe_working.as_path().join(".git").exists() && app.git_repo_url.trim().is_empty() {
            let safe_branch = if branch.is_empty() {
                "main"
            } else {
                validate_no_flag_injection(&branch, "gitBranch")?
            };
            if webserver
                .executor()
                .is_binary_available(AllowedBinary::Git)
            {
                let pull_out = webserver
                    .executor()
                    .run_with_env(
                        AllowedBinary::Git,
                        &[
                            "-c",
                            "protocol.file.allow=never",
                            "-c",
                            "protocol.ext.allow=never",
                            "-c",
                            "core.symlinks=false",
                            "pull",
                            "--ff-only",
                            "--",
                            "origin",
                            safe_branch,
                        ],
                        &[
                            ("GIT_TERMINAL_PROMPT", "0"),
                            ("GIT_ALLOW_PROTOCOL", "https:http:ssh"),
                        ],
                        Some(safe_working.as_path()),
                        BUILD_TIMEOUT,
                    )
                    .await?;
                if pull_out.success {
                    app.logs.push(format!(
                        "[{}] git pull --ff-only origin {safe_branch} succeeded.",
                        Utc::now().to_rfc3339()
                    ));
                } else {
                    return Err(PanelError::CommandFailed {
                        binary: "git",
                        exit_code: pull_out.exit_code,
                        stderr: pull_out.stderr,
                    });
                }
            }
        } else if config.is_production()
            || webserver
                .executor()
                .is_binary_available(AllowedBinary::Git)
        {
            let (clean_url, clean_branch, git_log) = clone_or_sync_git_repository(
                webserver.executor().as_ref(),
                safe_working.as_path(),
                &app.git_repo_url,
                &branch,
                config.is_production(),
            )
            .await?;
            app.git_repo_url = clean_url;
            if clean_branch != "default" && clean_branch != "HEAD" {
                app.git_branch = clean_branch;
            }
            app.logs.push(git_log);
        }
    }

    let app_env_pairs: Vec<(String, String)> = app
        .env_vars
        .iter()
        .map(|e| (e.key.clone(), e.value.clone()))
        .collect();
    let outcome = run_zero_node_js_css_build(
        safe_working.as_path(),
        &app.run_sub_dir,
        app.framework,
        &app.build_script,
        &app_env_pairs,
        config,
        webserver.executor().as_ref(),
    )
    .await;
    app.logs.extend(outcome.logs);
    ensure_wwwroot_ownership(
        safe_working.as_path(),
        config,
        webserver.executor().as_ref(),
    )
    .await;

    if !outcome.succeeded {
        store.upsert_app(&app)?;
        let last_err = app
            .logs
            .last()
            .cloned()
            .unwrap_or_else(|| "Zero-Node build failed during git deploy".to_string());
        return Err(PanelError::Conflict(format!(
            "Git deploy build failed for {}: {last_err}",
            app.domain
        )));
    }

    sync_app_runtime_after_build(&mut app, safe_working.as_path(), config, webserver).await?;

    let git_head_path = safe_working.as_path().join(".git/HEAD");
    let commit_ref = if let Ok(raw_head) = std::fs::read_to_string(&git_head_path) {
        let trimmed = raw_head.trim();
        if let Some(rel_ref) = trimmed.strip_prefix("ref: ") {
            let ref_path = safe_working.as_path().join(".git").join(rel_ref.trim());
            std::fs::read_to_string(ref_path)
                .map(|s| s.trim().chars().take(7).collect::<String>())
                .unwrap_or_else(|_| "HEAD".to_string())
        } else {
            trimmed.chars().take(7).collect::<String>()
        }
    } else {
        format!("{:07x}", Utc::now().timestamp() & 0x0fff_ffff)
    };

    app.last_deploy_commit = commit_ref.clone();
    app.last_deploy_time = Utc::now().to_rfc3339();
    app.logs.push(format!(
        "[{}] Git deploy synced branch '{}' @ commit {} ({})",
        app.last_deploy_time, app.git_branch, commit_ref, outcome.detected_stack
    ));

    store.upsert_app(&app)?;
    Ok(enrich_app(app, config, webserver).await)
}

#[allow(clippy::too_many_arguments)]
pub async fn update_app_config(
    id: &str,
    workers: u32,
    memory_limit_mb: u64,
    rate_limit_rps: u32,
    ssl_enabled: Option<bool>,
    http3_quic: Option<bool>,
    websocket_enabled: Option<bool>,
    env_vars: Vec<EnvVar>,
    store: &ModuleStore,
    config: &Config,
    webserver: &WebServerManager,
) -> Result<ManagedApp, PanelError> {
    let mut app = store
        .get_app(id)?
        .ok_or_else(|| PanelError::NotFound(format!("application '{id}' not found")))?;

    let resolved_env_vars: Vec<EnvVar> = env_vars
        .into_iter()
        .map(|mut ev| {
            if ev.value == MASKED_ENV_VALUE {
                if let Some(prev) = app.env_vars.iter().find(|p| p.key == ev.key) {
                    ev.value = prev.value.clone();
                }
            }
            ev
        })
        .collect();

    let mut validated_envs = Vec::with_capacity(resolved_env_vars.len());
    for v in &resolved_env_vars {
        validated_envs.push(validate_env_var(v)?);
    }

    let domain = Domain::parse(&app.domain)?;
    let safe_working = SafePath::under_root(&config.wwwroot, &app.working_dir)?;
    let daemon_dir = resolve_project_source_dir(safe_working.as_path(), &app.run_sub_dir);
    if !app.systemd_unit.is_empty() {
        let unit = ServiceName::parse(&app.systemd_unit)?;
        let unit_file = unit.unit_file_name();
        let unit_path = config.systemd_unit_dir.join(&unit_file);
        let (normalized_exec, _) = normalize_zero_node_exec_command(
            app.framework,
            &app.exec_command,
            &daemon_dir,
            app.internal_port,
        );
        let exec_start = validate_exec_start(&normalized_exec)?;
        app.exec_command = exec_start.clone();
        ensure_default_js_envs(app.framework, app.internal_port, &mut validated_envs);
        let env_file_path = write_app_env_file(config, &unit, &validated_envs)?;
        let content = render_systemd_unit_for_user(
            &app.name,
            &domain,
            &daemon_dir,
            &exec_start,
            memory_limit_mb,
            &validated_envs,
            Some(&env_file_path),
            app.system_user.as_deref(),
        );
        atomic_write_file(&unit_path, content.as_bytes(), 0o644)?;
        let executor = webserver.executor();
        let reload = executor
            .run(AllowedBinary::Systemctl, &["daemon-reload"], SYSTEMD_TIMEOUT)
            .await?;
        if !reload.success {
            return Err(PanelError::CommandFailed {
                binary: "systemctl",
                exit_code: reload.exit_code,
                stderr: reload.stderr,
            });
        }
        let current = query_unit_metrics(executor.as_ref(), &unit_file).await?;
        if current.active {
            let restart = executor
                .run(AllowedBinary::Systemctl, &["restart", &unit_file], SYSTEMD_TIMEOUT)
                .await?;
            if !restart.success {
                return Err(PanelError::CommandFailed {
                    binary: "systemctl",
                    exit_code: restart.exit_code,
                    stderr: restart.stderr,
                });
            }
        }
    }

    let prev_rps = app.rate_limit_rps;
    let prev_ssl = app.ssl_enabled;
    let prev_h3 = app.http3_quic;
    let prev_ws = app.websocket_enabled;

    app.workers = workers;
    app.memory_limit_mb = memory_limit_mb;
    app.rate_limit_rps = rate_limit_rps;
    if let Some(ssl) = ssl_enabled {
        let cert_ready = webserver
            .ssl
            .site_cert_paths(&domain)
            .map(|(cert, key)| cert.is_file() && key.is_file())
            .unwrap_or(false);
        app.ssl_enabled = ssl && cert_ready;
    }
    if let Some(h3) = http3_quic {
        app.http3_quic = h3;
    }
    if let Some(ws) = websocket_enabled {
        app.websocket_enabled = ws;
    }
    app.env_vars = resolved_env_vars;

    let vhost_changed = app.rate_limit_rps != prev_rps
        || app.ssl_enabled != prev_ssl
        || app.http3_quic != prev_h3
        || app.websocket_enabled != prev_ws;

    // Re-render and apply vhost when rate_limit_rps, ssl_enabled, http3_quic, or websocket_enabled changed
    if vhost_changed {
        if let Ok(aliases) = parse_app_aliases(&app) {
            let effective_doc_root =
                resolve_effective_doc_root(safe_working.as_path(), &app.run_sub_dir, app.framework);
            if let Ok(mut spec) = build_site_spec_for_app(
                domain,
                aliases,
                &effective_doc_root,
                &config.wwwroot,
                app.framework,
                php_fpm_from_tag(app.php_version),
                app.internal_port,
                app.ssl_enabled,
                app.force_https,
            ) {
                spec.http3_quic = if app.ssl_enabled { app.http3_quic } else { false };
                spec.websocket_enabled = app.websocket_enabled;
                spec.rate_limit_rps = app.rate_limit_rps;
                map_site_rules_to_spec(
                    &mut spec,
                    app.redirects.as_deref(),
                    app.hotlink_protection.as_ref(),
                    app.directory_auth.as_deref(),
                );
                if let Ok(rendered) = webserver.upsert_and_apply_site(&spec, None).await {
                    app.url_rewrite_rules = rendered.content;
                    app.nginx_vhost = rendered.config_path.display().to_string();
                }
            }
        }
    }

    store.upsert_app(&app)?;

    Ok(enrich_app(app, config, webserver).await)
}

#[allow(clippy::too_many_arguments)]
pub async fn update_site_settings(
    id: &str,
    ssl_enabled: Option<bool>,
    force_https: Option<bool>,
    http3_quic: Option<bool>,
    websocket_enabled: Option<bool>,
    rate_limit_rps: Option<u32>,
    redirects: Option<Vec<crate::api::contract::RedirectRuleItem>>,
    hotlink_protection: Option<crate::api::contract::HotlinkProtectionConfig>,
    directory_auth: Option<Vec<crate::api::contract::DirectoryPrivacyItem>>,
    url_rewrite_preset: Option<RewritePresetType>,
    url_rewrite_rules: Option<String>,
    store: &ModuleStore,
    config: &Config,
    webserver: &WebServerManager,
) -> Result<ManagedApp, PanelError> {
    let mut app = store
        .get_app(id)?
        .ok_or_else(|| PanelError::NotFound(format!("application '{id}' not found")))?;
    let domain = Domain::parse(&app.domain)?;
    let mut aliases = Vec::new();
    for a in &app.aliases {
        aliases.push(Domain::parse(a)?);
    }
    let next_ssl = ssl_enabled.unwrap_or(app.ssl_enabled);
    let next_force = if next_ssl {
        force_https.unwrap_or(app.force_https)
    } else {
        false
    };
    let next_h3 = if next_ssl {
        http3_quic.unwrap_or(app.http3_quic)
    } else {
        false
    };
    let next_ws = websocket_enabled.unwrap_or(app.websocket_enabled);
    let next_rps = rate_limit_rps.unwrap_or(app.rate_limit_rps);

    if next_ssl {
        let existing_status = webserver.ssl.read_cert_status(&domain).await.ok();
        let has_trusted_ca_cert = existing_status.as_ref().is_some_and(|st| {
            st.present
                && st.status != SslCertState::Expired
                && st.provider.as_deref() != Some("Self-Signed")
        });
        let mut cert_ready = existing_status.as_ref().is_some_and(|st| st.present);

        if !has_trusted_ca_cert
            && (config.is_production()
                || webserver
                    .executor()
                    .is_binary_available(AllowedBinary::Certbot))
        {
            apply_app_ssl_vhost(&mut app, cert_ready, false, store, config, webserver).await?;
            if config.is_production() {
                let _ = webserver.ssl.ensure_acme_webroot_permissions();
                let _ = webserver.reload_or_start_configured_engine().await;
                ensure_ssl_firewall_ports(config, webserver).await;
                if let Err(err) = webserver
                    .ssl
                    .verify_acme_http01_reachable(&domain, webserver.probe_addr())
                    .await
                {
                    tracing::warn!(
                        domain = %domain.as_str(),
                        error = %err,
                        "ACME HTTP-01 local loopback preflight warning before Certbot"
                    );
                }
            }
            if let Ok(issued) = webserver
                .ssl
                .issue_or_renew_letsencrypt_with_options(
                    &domain,
                    &aliases,
                    None,
                    config.is_production(),
                    false,
                    false,
                )
                .await
            {
                if issued.present {
                    cert_ready = true;
                }
            }
        }
        if !cert_ready
            && config.is_production()
            && webserver
                .executor()
                .is_binary_available(AllowedBinary::OpenSsl)
        {
            if let Ok(self_issued) = webserver
                .ssl
                .issue_self_signed(&domain, &aliases, 3650)
                .await
            {
                cert_ready = self_issued.present;
            }
        }
        if !cert_ready {
            return Err(PanelError::Validation(format!(
                "Chưa có chứng chỉ SSL cho {} — hãy mở trình quản lý SSL để cấp Let's Encrypt, dán chứng chỉ PEM, hoặc tạo chứng chỉ Self-Signed.",
                domain.as_str()
            )));
        }
    }

    let next_redirects = redirects.or_else(|| app.redirects.clone());
    let next_hotlink = hotlink_protection.or_else(|| app.hotlink_protection.clone());
    let next_dir_auth = directory_auth.or_else(|| app.directory_auth.clone());

    let working = SafePath::under_root(&config.wwwroot, &app.working_dir)?;
    let effective_doc_root =
        resolve_effective_doc_root(working.as_path(), &app.run_sub_dir, app.framework);
    let mut spec = build_site_spec_for_app(
        domain,
        aliases,
        &effective_doc_root,
        &config.wwwroot,
        app.framework,
        php_fpm_from_tag(app.php_version),
        app.internal_port,
        next_ssl,
        next_force,
    )?;
    spec.http3_quic = next_h3;
    spec.websocket_enabled = next_ws;
    spec.rate_limit_rps = next_rps;
    map_site_rules_to_spec(
        &mut spec,
        next_redirects.as_deref(),
        next_hotlink.as_ref(),
        next_dir_auth.as_deref(),
    );

    let rendered = webserver.upsert_and_apply_site(&spec, None).await?;
    if next_ssl && config.is_production() {
        let _ = webserver.reload_or_start_configured_engine().await;
        ensure_ssl_firewall_ports(config, webserver).await;
    }
    app.ssl_enabled = next_ssl;
    app.force_https = next_force;
    app.http3_quic = next_h3;
    app.websocket_enabled = next_ws;
    app.rate_limit_rps = next_rps;
    app.redirects = next_redirects;
    app.hotlink_protection = next_hotlink;
    // Strip plaintext passwords before persisting ManagedApp metadata to SQLite.
    app.directory_auth = next_dir_auth.map(|list| {
        list.into_iter()
            .map(|mut item| {
                item.password = None;
                item
            })
            .collect()
    });
    if let Some(preset) = url_rewrite_preset {
        app.url_rewrite_preset = preset;
    }
    app.url_rewrite_rules = url_rewrite_rules.unwrap_or(rendered.content);
    app.nginx_vhost = rendered.config_path.display().to_string();
    store.upsert_app(&app)?;
    sync_wordpress_siteurl_for_app(&app, &effective_doc_root, next_ssl, store, webserver).await;
    Ok(enrich_app(app, config, webserver).await)
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSslOverview {
    pub app_id: String,
    pub domain: String,
    pub aliases: Vec<String>,
    pub ssl_enabled: bool,
    pub force_https: bool,
    pub http3_quic: bool,
    pub web_server_engine: WebServerEngineType,
    pub certbot_installed: bool,
    pub openssl_installed: bool,
    pub acme_webroot: String,
    pub cert: SiteSslStatus,
    pub dns_preflight: Vec<SslDnsPreflight>,
    pub renewal_timer: SslRenewalTimerStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}

fn parse_app_aliases(app: &ManagedApp) -> Result<Vec<Domain>, PanelError> {
    let mut out = Vec::with_capacity(app.aliases.len());
    for raw in &app.aliases {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let parsed = Domain::parse(trimmed)?;
            if parsed.as_str() != app.domain.as_str()
                && !out.iter().any(|d: &Domain| d.as_str() == parsed.as_str())
            {
                out.push(parsed);
            }
        }
    }
    Ok(out)
}

/// If `app` is a WordPress site with a linked MariaDB database, automatically updates `siteurl` and `home`
/// in `wp_options` to match `https://` or `http://` so WordPress does not suffer mixed-content or redirect loops.
async fn sync_wordpress_siteurl_for_app(
    app: &ManagedApp,
    effective_doc_root: &Path,
    ssl_enabled: bool,
    store: &ModuleStore,
    webserver: &WebServerManager,
) {
    if is_php_runtime(app.framework) && effective_doc_root.join("wp-config.php").is_file() {
        if let Some(ref db_name) = app.linked_db_name {
            let db_id = format!("db-mysql-{}", db_name.trim());
            let scheme = if ssl_enabled { "https" } else { "http" };
            let target_url = format!("{scheme}://{}", app.domain);
            let escaped_url = target_url.replace('\\', "\\\\").replace('\'', "\\'");
            let sql = format!(
                "UPDATE `wp_options` SET `option_value` = '{escaped_url}' WHERE `option_name` IN ('siteurl', 'home');"
            );
            let _ = crate::modules::databases::execute_sql_query(
                store,
                webserver.executor().as_ref(),
                &db_id,
                &sql,
            )
            .await;
        }
    }
}

async fn apply_app_ssl_vhost(
    app: &mut ManagedApp,
    ssl_enabled: bool,
    force_https: bool,
    store: &ModuleStore,
    config: &Config,
    webserver: &WebServerManager,
) -> Result<(), PanelError> {
    let domain = Domain::parse(&app.domain)?;
    let aliases = parse_app_aliases(app)?;
    let working = SafePath::under_root(&config.wwwroot, &app.working_dir)?;
    let effective_doc_root =
        resolve_effective_doc_root(working.as_path(), &app.run_sub_dir, app.framework);
    let effective_force = if ssl_enabled { force_https } else { false };
    let effective_h3 = if ssl_enabled { app.http3_quic } else { false };

    let mut spec = build_site_spec_for_app(
        domain,
        aliases,
        &effective_doc_root,
        &config.wwwroot,
        app.framework,
        php_fpm_from_tag(app.php_version),
        app.internal_port,
        ssl_enabled,
        effective_force,
    )?;
    spec.http3_quic = effective_h3;
    spec.websocket_enabled = app.websocket_enabled;
    spec.rate_limit_rps = app.rate_limit_rps;
    map_site_rules_to_spec(
        &mut spec,
        app.redirects.as_deref(),
        app.hotlink_protection.as_ref(),
        app.directory_auth.as_deref(),
    );

    let rendered = webserver.upsert_and_apply_site(&spec, None).await?;
    app.ssl_enabled = ssl_enabled;
    app.force_https = effective_force;
    app.http3_quic = effective_h3;
    app.url_rewrite_rules = rendered.content;
    app.nginx_vhost = rendered.config_path.display().to_string();
    store.upsert_app(app)?;
    sync_wordpress_siteurl_for_app(app, &effective_doc_root, ssl_enabled, store, webserver).await;
    Ok(())
}

pub async fn get_app_ssl_overview(
    id: &str,
    store: &ModuleStore,
    webserver: &WebServerManager,
) -> Result<AppSslOverview, PanelError> {
    let app = store
        .get_app(id)?
        .ok_or_else(|| PanelError::NotFound(format!("application '{id}' not found")))?;
    let domain = Domain::parse(&app.domain)?;
    let aliases = parse_app_aliases(&app)?;
    let (cert_res, dns_preflight, renewal_timer) = tokio::join!(
        webserver.ssl.read_cert_status(&domain),
        webserver.ssl.check_dns_preflight(&domain, &aliases),
        webserver.ssl.renewal_timer_status(),
    );
    let cert = cert_res?;
    let exec = webserver.executor();
    let engine = match webserver.store.load_config().map(|c| c.frontend_engine) {
        Ok(EngineKind::Ferrousx) => WebServerEngineType::FerrousX,
        _ => WebServerEngineType::Nginx,
    };
    let notice = if cert.present && cert.provider.as_deref() == Some("Self-Signed") {
        Some(
            "Website đang dùng chứng chỉ tự ký (Self-Signed) — Safari/Chrome sẽ cảnh báo nếu truy cập trực tiếp không qua Cloudflare Proxy. Hãy nhấn 'Cấp chứng chỉ Let's Encrypt' bên dưới để đổi sang chứng chỉ CA hợp lệ miễn phí."
                .to_string(),
        )
    } else {
        None
    };

    Ok(AppSslOverview {
        app_id: app.id,
        domain: app.domain,
        aliases: aliases.into_iter().map(|d| d.as_str().to_string()).collect(),
        ssl_enabled: app.ssl_enabled,
        force_https: app.force_https,
        http3_quic: app.http3_quic,
        web_server_engine: engine,
        certbot_installed: exec.is_binary_available(AllowedBinary::Certbot),
        openssl_installed: exec.is_binary_available(AllowedBinary::OpenSsl),
        acme_webroot: webserver
            .ssl
            .paths()
            .acme_webroot
            .as_path()
            .display()
            .to_string(),
        cert,
        dns_preflight,
        renewal_timer,
        notice,
    })
}

fn site_vhost_exists(domain: &Domain, webserver: &WebServerManager) -> bool {
    match webserver.store.load_config().map(|c| c.frontend_engine) {
        Ok(EngineKind::Ferrousx) => webserver
            .ferrousx
            .paths()
            .sites_dir
            .join(format!("{}.toml", domain.as_str()))
            .is_file(),
        _ => webserver
            .nginx
            .paths()
            .sites_enabled
            .join(format!("{}.conf", domain.as_str()))
            .exists(),
    }
}

/// Best-effort opens TCP 80 and 443 in UFW on production VPS hosts if UFW is installed and active.
async fn ensure_ssl_firewall_ports(config: &Config, webserver: &WebServerManager) {
    if !config.is_production() {
        return;
    }
    let exec = webserver.executor();
    if !exec.is_binary_available(AllowedBinary::Ufw) {
        return;
    }
    let active = exec
        .run(AllowedBinary::Ufw, &["status"], Duration::from_secs(5))
        .await
        .map(|o| o.success && o.stdout.contains("Status: active"))
        .unwrap_or(false);
    if !active {
        return;
    }
    let _ = exec
        .run(AllowedBinary::Ufw, &["allow", "80/tcp"], Duration::from_secs(5))
        .await;
    let _ = exec
        .run(AllowedBinary::Ufw, &["allow", "443/tcp"], Duration::from_secs(5))
        .await;
}

#[allow(clippy::too_many_arguments)]
pub async fn install_app_ssl_letsencrypt(
    id: &str,
    email_raw: Option<&str>,
    extra_aliases: &[String],
    force_https: bool,
    auto_install_certbot: bool,
    force_renewal: bool,
    skip_dns_check: bool,
    store: &ModuleStore,
    config: &Config,
    webserver: &WebServerManager,
) -> Result<AppSslOverview, PanelError> {
    let mut app = store
        .get_app(id)?
        .ok_or_else(|| PanelError::NotFound(format!("application '{id}' not found")))?;
    let domain = Domain::parse(&app.domain)?;
    let email = match email_raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => Some(AcmeEmail::parse(raw)?),
        None => None,
    };

    let mut aliases = parse_app_aliases(&app)?;
    let mut aliases_changed = false;
    for raw in extra_aliases {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parsed = Domain::parse(trimmed)?;
        if parsed.as_str() != domain.as_str()
            && !aliases.iter().any(|d| d.as_str() == parsed.as_str())
        {
            aliases.push(parsed);
            aliases_changed = true;
        }
    }

    let cert_files_present = webserver.ssl.site_cert_ready(&domain);

    // Ensure the site vhost exists and serves `/.well-known/acme-challenge/` on port 80 (and 443 if a cert already exists) before running Certbot.
    if aliases_changed {
        app.aliases = aliases.iter().map(|d| d.as_str().to_string()).collect();
    }
    let safe_ssl = cert_files_present;
    let safe_force = safe_ssl && app.force_https;
    if aliases_changed
        || !site_vhost_exists(&domain, webserver)
        || (app.ssl_enabled && !cert_files_present)
        || config.is_production()
    {
        apply_app_ssl_vhost(&mut app, safe_ssl, safe_force, store, config, webserver).await?;
    }

    let _ = webserver.ssl.ensure_acme_webroot_permissions();
    if config.is_production() {
        let _ = webserver.reload_or_start_configured_engine().await;
        ensure_ssl_firewall_ports(config, webserver).await;
        if let Err(err) = webserver
            .ssl
            .verify_acme_http01_reachable(&domain, webserver.probe_addr())
            .await
        {
            tracing::warn!(
                domain = %domain.as_str(),
                error = %err,
                "ACME HTTP-01 local loopback preflight warning; proceeding with Certbot webroot challenge"
            );
        }
    }

    let issue_err = match webserver
        .ssl
        .issue_or_renew_letsencrypt_with_options(
            &domain,
            &aliases,
            email.as_ref(),
            auto_install_certbot,
            force_renewal,
            skip_dns_check,
        )
        .await
    {
        Ok(issued) if issued.present => {
            apply_app_ssl_vhost(&mut app, true, force_https, store, config, webserver).await?;
            return finalize_app_ssl_install(id, store, config, webserver).await;
        }
        Ok(issued) => PanelError::BadGateway(format!(
            "Certbot kết thúc nhưng không tìm thấy tệp chứng chỉ tại {}",
            issued.cert_path
        )),
        Err(err) => err,
    };

    if config.is_production()
        && webserver
            .executor()
            .is_binary_available(AllowedBinary::OpenSsl)
    {
        let fallback_ready = if webserver.ssl.site_cert_ready(&domain) {
            true
        } else {
            webserver
                .ssl
                .issue_self_signed(&domain, &aliases, 3650)
                .await
                .map(|s| s.present)
                .unwrap_or(false)
        };
        if fallback_ready {
            apply_app_ssl_vhost(&mut app, true, false, store, config, webserver).await?;
            let mut overview = finalize_app_ssl_install(id, store, config, webserver).await?;
            overview.notice = Some(format!(
                "Đã kích hoạt ngay HTTPS (cổng 443) với chứng chỉ OpenSSL X.509 (tương thích Cloudflare Full SSL & trình duyệt). Lưu ý Let's Encrypt ACME HTTP-01 chưa cấp được do: {issue_err}"
            ));
            return Ok(overview);
        }
    }

    Err(issue_err)
}

async fn finalize_app_ssl_install(
    id: &str,
    store: &ModuleStore,
    config: &Config,
    webserver: &WebServerManager,
) -> Result<AppSslOverview, PanelError> {
    if config.is_production() {
        let _ = webserver.reload_or_start_configured_engine().await;
        ensure_ssl_firewall_ports(config, webserver).await;
    }
    get_app_ssl_overview(id, store, webserver).await
}

pub async fn install_app_ssl_custom(
    id: &str,
    fullchain_pem: &str,
    private_key_pem: &str,
    force_https: bool,
    store: &ModuleStore,
    config: &Config,
    webserver: &WebServerManager,
) -> Result<AppSslOverview, PanelError> {
    let mut app = store
        .get_app(id)?
        .ok_or_else(|| PanelError::NotFound(format!("application '{id}' not found")))?;
    let domain = Domain::parse(&app.domain)?;

    let installed = webserver
        .ssl
        .install_custom_pem(&domain, fullchain_pem, private_key_pem)
        .await?;
    if !installed.present {
        return Err(PanelError::Validation(
            "Không thể xác minh chứng chỉ vừa cài đặt trên đĩa.".to_string(),
        ));
    }

    apply_app_ssl_vhost(&mut app, true, force_https, store, config, webserver).await?;
    finalize_app_ssl_install(id, store, config, webserver).await
}

pub async fn install_app_ssl_self_signed(
    id: &str,
    validity_days: u32,
    force_https: bool,
    store: &ModuleStore,
    config: &Config,
    webserver: &WebServerManager,
) -> Result<AppSslOverview, PanelError> {
    let mut app = store
        .get_app(id)?
        .ok_or_else(|| PanelError::NotFound(format!("application '{id}' not found")))?;
    let domain = Domain::parse(&app.domain)?;
    let aliases = parse_app_aliases(&app)?;

    let installed = webserver
        .ssl
        .issue_self_signed(&domain, &aliases, validity_days)
        .await?;
    if !installed.present {
        return Err(PanelError::BadGateway(
            "OpenSSL tạo chứng chỉ Self-Signed thất bại.".to_string(),
        ));
    }

    apply_app_ssl_vhost(&mut app, true, force_https, store, config, webserver).await?;
    finalize_app_ssl_install(id, store, config, webserver).await
}

pub async fn update_app_ssl_settings(
    id: &str,
    force_https: Option<bool>,
    enable_auto_renew: Option<bool>,
    store: &ModuleStore,
    config: &Config,
    webserver: &WebServerManager,
) -> Result<AppSslOverview, PanelError> {
    let mut app = store
        .get_app(id)?
        .ok_or_else(|| PanelError::NotFound(format!("application '{id}' not found")))?;

    if let Some(force) = force_https {
        if force && !app.ssl_enabled {
            return Err(PanelError::Conflict(
                "Cần bật HTTPS / cài chứng chỉ SSL trước khi bật ép chuyển hướng HTTPS (301)."
                    .to_string(),
            ));
        }
        let cur_ssl = app.ssl_enabled;
        apply_app_ssl_vhost(&mut app, cur_ssl, force, store, config, webserver).await?;
    }

    if enable_auto_renew == Some(true) {
        webserver.ssl.install_renewal_timer().await?;
    }

    get_app_ssl_overview(id, store, webserver).await
}

pub async fn disable_app_ssl(
    id: &str,
    delete_cert_files: bool,
    store: &ModuleStore,
    config: &Config,
    webserver: &WebServerManager,
) -> Result<AppSslOverview, PanelError> {
    let mut app = store
        .get_app(id)?
        .ok_or_else(|| PanelError::NotFound(format!("application '{id}' not found")))?;
    let domain = Domain::parse(&app.domain)?;

    apply_app_ssl_vhost(&mut app, false, false, store, config, webserver).await?;
    if delete_cert_files {
        let _ = webserver.ssl.remove_site_cert_files(&domain)?;
    }

    get_app_ssl_overview(id, store, webserver).await
}

pub async fn renew_ssl(
    id: &str,
    store: &ModuleStore,
    config: &Config,
    webserver: &WebServerManager,
) -> Result<ManagedApp, PanelError> {
    let mut app = store
        .get_app(id)?
        .ok_or_else(|| PanelError::NotFound(format!("application '{id}' not found")))?;
    let domain = Domain::parse(&app.domain)?;
    let aliases = parse_app_aliases(&app)?;

    let current_cert = webserver.ssl.read_cert_status(&domain).await?;
    let is_self_signed = current_cert
        .issuer
        .as_deref()
        .is_some_and(|i| i.to_ascii_lowercase().contains("self-signed"))
        || current_cert.provider.as_deref() == Some("Self-Signed");
    let le_res = if !current_cert.present || is_self_signed {
        let cur_ssl = app.ssl_enabled && current_cert.present;
        let cur_force = app.force_https && cur_ssl;
        apply_app_ssl_vhost(&mut app, cur_ssl, cur_force, store, config, webserver).await?;
        webserver
            .ssl
            .issue_or_renew_letsencrypt(&domain, &aliases, None, true, false)
            .await
            .map(|_| ())
    } else {
        webserver.ssl.renew_all().await
    };

    if let Err(err) = le_res {
        if config.is_production()
            && webserver
                .executor()
                .is_binary_available(AllowedBinary::OpenSsl)
        {
            let has_cert = webserver
                .ssl
                .site_cert_paths(&domain)
                .map(|(c, k)| c.is_file() && k.is_file())
                .unwrap_or(false);
            if !has_cert {
                let _ = webserver.ssl.issue_self_signed(&domain, &aliases, 3650).await;
            }
        } else {
            return Err(err);
        }
    }

    let updated_cert = webserver.ssl.read_cert_status(&domain).await?;
    if updated_cert.present && !app.ssl_enabled {
        let cur_force = app.force_https;
        apply_app_ssl_vhost(&mut app, true, cur_force, store, config, webserver).await?;
    } else {
        webserver.reload_configured_engine().await?;
    }

    Ok(enrich_app(app, config, webserver).await)
}

pub async fn test_http_live(
    id: &str,
    store: &ModuleStore,
    webserver: &WebServerManager,
) -> Result<WebsiteLiveTestResult, PanelError> {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let app = store
        .get_app(id)?
        .ok_or_else(|| PanelError::NotFound(format!("application '{id}' not found")))?;
    let domain = Domain::parse(&app.domain)?;
    let addr = webserver.probe_addr();
    let host_hdr = domain.as_str().to_string();
    let app_id_owned = app.id.clone();

    let start = std::time::Instant::now();
    let mut stream = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::net::TcpStream::connect(addr),
    )
    .await
    .map_err(|_| PanelError::BadGateway(format!("TCP connect to {addr} timed out for {host_hdr}")))?
    .map_err(|e| {
        PanelError::BadGateway(format!("TCP connect to {addr} failed for {host_hdr}: {e}"))
    })?;

    let req = format!(
        "GET / HTTP/1.1\r\nHost: {host_hdr}\r\nUser-Agent: ferrous-panel/1.0\r\nConnection: close\r\n\r\n"
    );
    tokio::time::timeout(Duration::from_secs(5), stream.write_all(req.as_bytes()))
        .await
        .map_err(|_| PanelError::BadGateway(format!("HTTP write timed out for {host_hdr}")))?
        .map_err(|e| PanelError::BadGateway(format!("HTTP write failed for {host_hdr}: {e}")))?;

    let mut buf = Vec::with_capacity(8192);
    let _ = tokio::time::timeout(
        Duration::from_secs(5),
        stream.take(65_536).read_to_end(&mut buf),
    )
    .await;

    let elapsed_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
    let raw = String::from_utf8_lossy(&buf);
    let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((raw.as_ref(), ""));
    let mut lines = head.lines();
    let status_line = lines.next().unwrap_or("");
    let mut parts = status_line.splitn(3, ' ');
    let proto = parts.next().unwrap_or("HTTP/1.1").to_string();
    let status_code = parts
        .next()
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| PanelError::BadGateway(format!("invalid HTTP status line: {status_line}")))?;
    let status_text = parts.next().unwrap_or("").trim().to_string();

    let mut headers = BTreeMap::new();
    for hline in lines {
        if let Some((k, v)) = hline.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let body_preview: String = body.chars().take(512).collect();
    Ok(WebsiteLiveTestResult {
        app_id: app_id_owned,
        domain: host_hdr.clone(),
        url: format!("http://{host_hdr}/"),
        status_code,
        status_text,
        latency_ms: elapsed_ms,
        protocol: proto,
        tls_cipher: "none (plain HTTP probe)".to_string(),
        headers,
        body_preview,
        verified_at: Utc::now().to_rfc3339(),
    })
}

pub async fn delete_app(
    id: &str,
    store: &ModuleStore,
    config: &Config,
    webserver: &WebServerManager,
) -> Result<Vec<ManagedApp>, PanelError> {
    delete_app_with_options(id, false, false, store, config, webserver).await
}

pub async fn delete_app_with_options(
    id: &str,
    delete_files: bool,
    delete_db: bool,
    store: &ModuleStore,
    config: &Config,
    webserver: &WebServerManager,
) -> Result<Vec<ManagedApp>, PanelError> {
    let app = store
        .get_app(id)?
        .ok_or_else(|| PanelError::NotFound(format!("application '{id}' not found")))?;
    let domain = Domain::parse(&app.domain)?;

    if !app.systemd_unit.is_empty() {
        let unit = ServiceName::parse(&app.systemd_unit)?;
        let unit_file = unit.unit_file_name();
        let executor = webserver.executor();
        if executor.is_binary_available(AllowedBinary::Systemctl) {
            let _ = executor
                .run(
                    AllowedBinary::Systemctl,
                    &["disable", "--now", &unit_file],
                    SYSTEMD_TIMEOUT,
                )
                .await;
        }
        let unit_path: PathBuf = config.systemd_unit_dir.join(&unit_file);
        if unit_path.exists() {
            let _ = std::fs::remove_file(&unit_path);
        }
        let env_path = config
            .data_dir
            .join("app-env")
            .join(format!("{}.env", unit.as_str()));
        if env_path.exists() {
            let _ = std::fs::remove_file(&env_path);
        }
        if executor.is_binary_available(AllowedBinary::Systemctl) {
            let _ = executor
                .run(AllowedBinary::Systemctl, &["daemon-reload"], SYSTEMD_TIMEOUT)
                .await;
        }
    }

    let _ = webserver.remove_and_apply_site(&domain).await;
    let htpasswd_path = Path::new("/etc/nginx/htpasswd").join(format!("{}.htpasswd", domain.as_str()));
    if htpasswd_path.is_file() {
        let _ = std::fs::remove_file(htpasswd_path);
    }

    if let Ok(all_dbs) = store.list_databases() {
        for mut db in all_dbs {
            let matches_link = db.linked_app_id == app.id
                || app
                    .linked_db_name
                    .as_deref()
                    .is_some_and(|n| n.eq_ignore_ascii_case(&db.name));
            if !matches_link {
                continue;
            }
            if delete_db {
                let _ = crate::modules::databases::delete_database(
                    store,
                    webserver.executor().as_ref(),
                    &db.id,
                )
                .await;
            } else if !db.linked_app_id.is_empty() || !db.linked_app_name.is_empty() {
                db.linked_app_id.clear();
                db.linked_app_name.clear();
                let _ = store.insert_database(&db);
            }
        }
    }

    if delete_files {
        if let Ok(safe_working) = SafePath::under_root(&config.wwwroot, &app.working_dir) {
            let canon_root = std::fs::canonicalize(&config.wwwroot).unwrap_or_else(|_| config.wwwroot.clone());
            if safe_working.as_path() != canon_root && safe_working.as_path() != config.wwwroot.as_path() {
                let _ = std::fs::remove_dir_all(safe_working.as_path());
            }
        }
    }

    if let Some(ref sys_user) = app.system_user {
        crate::modules::ferrous_cms::remove_fcms_linux_user_if_unused(
            sys_user,
            id,
            store,
            config,
            webserver.executor().as_ref(),
        )
        .await;
    }

    store.delete_app(id)?;
    list_apps(store, config, webserver).await
}

// ============================================================================
// Live Vhost Config Editor (with Atomic Snapshot + Rollback) & Website Log Center
// ============================================================================

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppVhostInfo {
    pub app_id: String,
    pub domain: String,
    pub engine: String,
    pub config_path: String,
    pub exists: bool,
    pub content: String,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppVhostSaveResult {
    pub app_id: String,
    pub domain: String,
    pub engine: String,
    pub config_path: String,
    pub validation_output: String,
    pub reloaded: bool,
    pub saved_at: String,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppLogsResponse {
    pub app_id: String,
    pub domain: String,
    pub kind: String,
    pub source_path: String,
    pub is_shared_log: bool,
    pub size_bytes: u64,
    pub lines: usize,
    pub content: String,
    pub fetched_at: String,
}

fn resolve_app_vhost_path(
    domain: &Domain,
    webserver: &WebServerManager,
) -> Result<(EngineKind, PathBuf), PanelError> {
    let engine = webserver.store.load_config()?.frontend_engine;
    let path = match engine {
        EngineKind::Nginx => webserver
            .nginx
            .paths()
            .sites_available
            .join(format!("{}.conf", domain.as_str())),
        EngineKind::Ferrousx => webserver
            .ferrousx
            .paths()
            .sites_dir
            .join(format!("{}.toml", domain.as_str())),
    };
    Ok((engine, path))
}

pub async fn get_app_vhost(
    id: &str,
    store: &ModuleStore,
    webserver: &WebServerManager,
) -> Result<AppVhostInfo, PanelError> {
    let app = store
        .get_app(id)?
        .ok_or_else(|| PanelError::NotFound(format!("application '{id}' not found")))?;
    let domain = Domain::parse(&app.domain)?;
    let (engine, path) = resolve_app_vhost_path(&domain, webserver)?;

    let (exists, content) = if path.is_file() {
        (true, std::fs::read_to_string(&path)?)
    } else {
        (false, app.url_rewrite_rules.clone())
    };

    Ok(AppVhostInfo {
        app_id: app.id,
        domain: app.domain,
        engine: engine.as_str().to_string(),
        config_path: path.display().to_string(),
        exists,
        content,
    })
}

pub async fn save_app_vhost(
    id: &str,
    content: &str,
    store: &ModuleStore,
    webserver: &WebServerManager,
) -> Result<AppVhostSaveResult, PanelError> {
    if content.trim().is_empty() {
        return Err(PanelError::Validation(
            "Nội dung cấu hình Vhost không được để trống.".to_string(),
        ));
    }
    if content.len() > 256 * 1024 {
        return Err(PanelError::Validation(
            "Cấu hình Vhost vượt quá giới hạn tối đa 256 KiB.".to_string(),
        ));
    }
    if content.contains('\0') {
        return Err(PanelError::Forbidden(
            "Cấu hình Vhost chứa ký tự NUL không hợp lệ.".to_string(),
        ));
    }

    let mut app = store
        .get_app(id)?
        .ok_or_else(|| PanelError::NotFound(format!("application '{id}' not found")))?;
    let domain = Domain::parse(&app.domain)?;
    let (engine, path) = resolve_app_vhost_path(&domain, webserver)?;

    let snap = FileSnapshot::capture(&path)?;
    atomic_write_file(&path, content.as_bytes(), 0o644)?;

    let validation = match engine {
        EngineKind::Nginx => webserver.nginx.validate().await,
        EngineKind::Ferrousx => webserver.ferrousx.validate().await,
    };

    let report = match validation {
        Ok(rep) if rep.valid => rep,
        Ok(rep) => {
            let _ = snap.restore();
            return Err(PanelError::Validation(format!(
                "Kiểm tra cú pháp {} thất bại — đã tự động khôi phục cấu hình cũ:\n{}",
                engine.as_str(),
                rep.output
            )));
        }
        Err(err) => {
            let _ = snap.restore();
            return Err(err);
        }
    };

    let reload_res = match engine {
        EngineKind::Nginx => webserver.nginx.reload().await,
        EngineKind::Ferrousx => webserver.ferrousx.reload().await,
    };
    if let Err(err) = reload_res {
        let _ = snap.restore();
        return Err(err);
    }

    app.url_rewrite_rules = content.to_string();
    app.nginx_vhost = path.display().to_string();
    store.upsert_app(&app)?;

    Ok(AppVhostSaveResult {
        app_id: app.id,
        domain: app.domain,
        engine: engine.as_str().to_string(),
        config_path: path.display().to_string(),
        validation_output: report.output,
        reloaded: true,
        saved_at: Utc::now().to_rfc3339(),
    })
}

fn parse_nginx_log_directive(vhost: &str, directive: &str) -> Option<PathBuf> {
    for raw_line in vhost.lines() {
        let line = raw_line.trim();
        if line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix(directive) {
            let token = rest
                .trim()
                .split(|c: char| c.is_ascii_whitespace() || c == ';')
                .next()
                .unwrap_or("");
            if token.starts_with("/var/log/nginx/")
                && !token.contains("..")
                && !token.contains('\0')
                && token != "/var/log/nginx/"
            {
                return Some(PathBuf::from(token));
            }
        }
    }
    None
}

fn resolve_app_nginx_log_path(
    domain: &Domain,
    kind: &str,
    vhost_path: &Path,
) -> (PathBuf, bool) {
    let directive = if kind == "access" {
        "access_log"
    } else {
        "error_log"
    };
    if let Ok(vhost_raw) = std::fs::read_to_string(vhost_path) {
        if let Some(custom_path) = parse_nginx_log_directive(&vhost_raw, directive) {
            let is_shared = custom_path == Path::new("/var/log/nginx/access.log")
                || custom_path == Path::new("/var/log/nginx/error.log");
            return (custom_path, is_shared);
        }
    }
    let per_site = PathBuf::from(format!("/var/log/nginx/{}.{kind}.log", domain.as_str()));
    if per_site.is_file() {
        return (per_site, false);
    }
    (PathBuf::from(format!("/var/log/nginx/{kind}.log")), true)
}

fn read_log_tail_sync(path: &Path, max_lines: usize) -> Result<(u64, String), PanelError> {
    if !path.is_file() {
        return Ok((
            0,
            format!("(Chưa có dữ liệu nhật ký tại {})", path.display()),
        ));
    }
    let mut f = std::fs::File::open(path)?;
    let size_bytes = f.metadata()?.len();
    const MAX_TAIL_BYTES: u64 = 128 * 1024;
    if size_bytes > MAX_TAIL_BYTES {
        f.seek(SeekFrom::Start(size_bytes - MAX_TAIL_BYTES))?;
    }
    let mut buf = Vec::new();
    f.read_to_end(&mut buf)?;
    let text = String::from_utf8_lossy(&buf);
    let lines_vec: Vec<&str> = text.lines().collect();
    let start = lines_vec.len().saturating_sub(max_lines);
    let tail = lines_vec[start..].join("\n");
    let display = if tail.trim().is_empty() {
        "(Tệp nhật ký hiện đang trống)".to_string()
    } else {
        tail
    };
    Ok((size_bytes, display))
}

pub async fn get_app_logs(
    id: &str,
    raw_kind: &str,
    lines: usize,
    store: &ModuleStore,
    webserver: &WebServerManager,
) -> Result<AppLogsResponse, PanelError> {
    let app = store
        .get_app(id)?
        .ok_or_else(|| PanelError::NotFound(format!("application '{id}' not found")))?;
    let domain = Domain::parse(&app.domain)?;
    let kind = match raw_kind.trim().to_ascii_lowercase().as_str() {
        "access" => "access",
        "journal" | "systemd" => "journal",
        _ => "error",
    };
    let clamped = lines.clamp(10, 500);

    if kind == "journal" {
        let engine = webserver.store.load_config()?.frontend_engine;
        let unit = if is_php_runtime(app.framework) {
            php_fpm_from_tag(app.php_version).systemd_unit().to_string()
        } else if !app.systemd_unit.is_empty() {
            let parsed = ServiceName::parse(&app.systemd_unit)?;
            parsed.unit_file_name()
        } else {
            match engine {
                EngineKind::Nginx => "nginx.service".to_string(),
                EngineKind::Ferrousx => "ferrousx.service".to_string(),
            }
        };
        let executor = webserver.executor();
        if !executor.is_binary_available(AllowedBinary::Journalctl) {
            return Err(PanelError::BinaryUnavailable("journalctl"));
        }
        let lines_str = clamped.to_string();
        let out = executor
            .run(
                AllowedBinary::Journalctl,
                &["-u", &unit, "-n", &lines_str, "--no-pager", "-o", "short-iso"],
                SYSTEMD_TIMEOUT,
            )
            .await?;
        let content = if !out.stdout.is_empty() {
            out.stdout
        } else if !out.stderr.is_empty() {
            out.stderr
        } else {
            format!("(Chưa có nhật ký systemd journald cho {unit})")
        };
        return Ok(AppLogsResponse {
            app_id: app.id,
            domain: app.domain,
            kind: "journal".to_string(),
            source_path: format!("journalctl -u {unit}"),
            is_shared_log: is_php_runtime(app.framework) || app.systemd_unit.is_empty(),
            size_bytes: u64::try_from(content.len()).unwrap_or(0),
            lines: clamped,
            content,
            fetched_at: Utc::now().to_rfc3339(),
        });
    }

    let vhost_path = webserver
        .nginx
        .paths()
        .sites_available
        .join(format!("{}.conf", domain.as_str()));
    let (log_path, is_shared_log) = resolve_app_nginx_log_path(&domain, kind, &vhost_path);
    let log_path_owned = log_path.clone();
    let (size_bytes, content) =
        tokio::task::spawn_blocking(move || read_log_tail_sync(&log_path_owned, clamped))
            .await
            .map_err(|_| PanelError::Internal("log reader worker cancelled".to_string()))??;

    Ok(AppLogsResponse {
        app_id: app.id,
        domain: app.domain,
        kind: kind.to_string(),
        source_path: log_path.display().to_string(),
        is_shared_log,
        size_bytes,
        lines: clamped,
        content,
        fetched_at: Utc::now().to_rfc3339(),
    })
}

pub async fn clear_app_logs(
    id: &str,
    raw_kind: &str,
    store: &ModuleStore,
    webserver: &WebServerManager,
) -> Result<AppLogsResponse, PanelError> {
    let app = store
        .get_app(id)?
        .ok_or_else(|| PanelError::NotFound(format!("application '{id}' not found")))?;
    let domain = Domain::parse(&app.domain)?;
    let kind = match raw_kind.trim().to_ascii_lowercase().as_str() {
        "access" => "access",
        "error" => "error",
        _ => {
            return Err(PanelError::Validation(
                "Chỉ hỗ trợ làm trống nhật ký 'access' hoặc 'error' (không xóa journald).".to_string(),
            ))
        }
    };

    let vhost_path = webserver
        .nginx
        .paths()
        .sites_available
        .join(format!("{}.conf", domain.as_str()));
    let (log_path, is_shared_log) = resolve_app_nginx_log_path(&domain, kind, &vhost_path);

    if !log_path.starts_with("/var/log/nginx") {
        return Err(PanelError::Forbidden(
            "Chỉ cho phép làm trống tệp nhật ký nằm bên trong /var/log/nginx/.".to_string(),
        ));
    }
    if let Ok(meta) = std::fs::symlink_metadata(&log_path) {
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(PanelError::Forbidden(
                "Từ chối thao tác trên symlink hoặc thư mục không hợp lệ.".to_string(),
            ));
        }
        std::fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&log_path)?;
    }

    Ok(AppLogsResponse {
        app_id: app.id,
        domain: app.domain,
        kind: kind.to_string(),
        source_path: log_path.display().to_string(),
        is_shared_log,
        size_bytes: 0,
        lines: 0,
        content: "(Đã làm trống tệp nhật ký)".to_string(),
        fetched_at: Utc::now().to_rfc3339(),
    })
}

fn has_any_runnable_source(working_dir: &Path, framework: WebsiteRuntimeType) -> bool {
    if is_rust_runtime(framework) {
        return working_dir.join("Cargo.toml").is_file()
            || detect_rust_release_binary(working_dir).is_some();
    }
    for marker in [
        "package.json",
        "deno.json",
        "deno.jsonc",
        "pyproject.toml",
        "requirements.txt",
        "go.mod",
        ".next/standalone/server.js",
        ".output/server/index.mjs",
        "dist/server/entry.mjs",
        "dist/main.js",
        "build/index.js",
        "build/server/index.js",
    ] {
        if working_dir.join(marker).is_file() {
            return true;
        }
    }
    let mut stack = vec![(working_dir.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        if depth > 3 {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if matches!(name.as_str(), ".git" | "node_modules" | "vendor" | "target") {
                continue;
            }
            let Ok(meta) = std::fs::symlink_metadata(&p) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push((p, depth + 1));
            } else if let Some(ext) = p.extension().and_then(|s| s.to_str()) {
                if matches!(
                    ext.to_ascii_lowercase().as_str(),
                    "js" | "mjs" | "cjs" | "ts" | "tsx" | "py" | "go" | "rs" | "html" | "php"
                ) {
                    return true;
                }
            }
        }
    }
    false
}

/// Synchronizes live web runtime state immediately after File Manager mutates or deletes files:
/// 1. Removes stale auto-generated build directories (`dist/`, `build/`, `out/`, `.next/`, `.output/`, `target/`)
///    when the user deletes core project source files so old compiled bundles stop serving.
/// 2. Re-evaluates `effective_doc_root` and updates + reloads the FerrousX / Nginx VirtualHost if the served root changed.
/// 3. Stops `ferrous-app-<domain>.service` immediately when all runnable source/binaries are deleted from RAM-backed apps
///    (or restarts the unit when source files are updated/partially modified).
/// 4. Reloads active `php*-fpm.service` on PHP websites so Zend OPcache drops deleted/modified `.php` scripts immediately.
pub async fn sync_app_runtime_after_file_change(
    app_id: &str,
    affected_rels: &[String],
    is_destructive: bool,
    store: &ModuleStore,
    config: &Config,
    webserver: &WebServerManager,
) {
    let Ok(Some(mut app)) = store.get_app(app_id) else {
        return;
    };
    let Ok(working) = SafePath::under_root(&config.wwwroot, &app.working_dir) else {
        return;
    };
    let _ = std::fs::create_dir_all(working.as_path());
    if let Ok(mut guard) = dir_size_cache().lock() {
        guard.remove(working.as_path());
    }

    if is_destructive && app.run_sub_dir.trim().is_empty() {
        let touched_core_source = affected_rels.iter().any(|r| {
            let clean = r.trim_matches('/');
            matches!(
                clean,
                "*"
                    | "src"
                    | "app"
                    | "pages"
                    | "index.html"
                    | "index.htm"
                    | "index.php"
                    | "package.json"
                    | "Cargo.toml"
                    | "deno.json"
                    | "deno.jsonc"
                    | "main.py"
                    | "app.py"
                    | "go.mod"
            )
        });
        let no_root_source_left = !working.as_path().join("src").exists()
            && !working.as_path().join("app").exists()
            && !working.as_path().join("pages").exists()
            && !working.as_path().join("package.json").exists()
            && !working.as_path().join("index.html").exists()
            && !working.as_path().join("index.php").exists()
            && !working.as_path().join("Cargo.toml").exists();

        if touched_core_source && no_root_source_left {
            for build_dir in ["dist", "build", "out", ".next", ".output", "target"] {
                let candidate = working.as_path().join(build_dir);
                if std::fs::symlink_metadata(&candidate).is_ok() {
                    let _ = crate::modules::files::force_remove_entry(&candidate);
                }
            }
        }
    }

    let effective_doc_root =
        resolve_effective_doc_root(working.as_path(), &app.run_sub_dir, app.framework);
    let _ = std::fs::create_dir_all(&effective_doc_root);

    if let Ok(domain) = Domain::parse(&app.domain) {
        let aliases: Vec<Domain> = app
            .aliases
            .iter()
            .filter_map(|a| Domain::parse(a).ok())
            .collect();
        if let Ok(mut spec) = build_site_spec_for_app(
            domain,
            aliases,
            &effective_doc_root,
            &config.wwwroot,
            app.framework,
            php_fpm_from_tag(app.php_version),
            app.internal_port,
            app.ssl_enabled,
            app.force_https,
        ) {
            spec.http3_quic = app.http3_quic;
            spec.websocket_enabled = app.websocket_enabled;
            spec.rate_limit_rps = app.rate_limit_rps;
            map_site_rules_to_spec(
                &mut spec,
                app.redirects.as_deref(),
                app.hotlink_protection.as_ref(),
                app.directory_auth.as_deref(),
            );
            let preferred_engine = app.web_server_engine.map(|e| match e {
                WebServerEngineType::FerrousX => EngineKind::Ferrousx,
                WebServerEngineType::Nginx => EngineKind::Nginx,
            });
            let preview_content = match preferred_engine.unwrap_or(EngineKind::Nginx) {
                EngineKind::Ferrousx => webserver.ferrousx.render_site(&spec).ok().map(|r| r.content),
                EngineKind::Nginx => webserver.nginx.render_site(&spec).ok().map(|r| r.content),
            };
            let vhost_changed = preview_content
                .as_deref()
                .is_some_and(|c| c != app.url_rewrite_rules);
            if vhost_changed {
                if let Ok(rendered) = webserver
                    .upsert_and_apply_site(&spec, preferred_engine)
                    .await
                {
                    app.url_rewrite_rules = rendered.content;
                    app.nginx_vhost = rendered.config_path.display().to_string();
                    let _ = store.upsert_app(&app);
                }
            }
        }
    }

    let executor = webserver.executor();
    if !is_static_runtime(app.framework) && !is_php_runtime(app.framework) && !app.systemd_unit.is_empty()
    {
        if !has_any_runnable_source(working.as_path(), app.framework) {
            if executor.is_binary_available(AllowedBinary::Systemctl) {
                let _ = executor
                    .run(
                        AllowedBinary::Systemctl,
                        &["stop", &app.systemd_unit],
                        SYSTEMD_TIMEOUT,
                    )
                    .await;
            }
            app.status = AppStatus::Stopped;
            app.pid = None;
            let _ = store.upsert_app(&app);
        } else if config.is_production() && executor.is_binary_available(AllowedBinary::Systemctl) {
            let _ = executor
                .run(
                    AllowedBinary::Systemctl,
                    &["restart", &app.systemd_unit],
                    SYSTEMD_TIMEOUT,
                )
                .await;
        }
    } else if is_php_runtime(app.framework)
        && config.is_production()
        && executor.is_binary_available(AllowedBinary::Systemctl)
    {
        let fpm_unit = php_fpm_from_tag(app.php_version).systemd_unit();
        let _ = executor
            .run(AllowedBinary::Systemctl, &["reload", fpm_unit], SYSTEMD_TIMEOUT)
            .await;
    }
}

