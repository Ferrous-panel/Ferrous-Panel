# FerrousPanel

<p>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="branding/ferrous-panel-on-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="branding/ferrous-panel-on-light.svg" />
    <img width="420" alt="FerrousPanel Logo" src="branding/ferrous-panel-on-dark.svg" />
  </picture>
</p>

[![License: MIT](https://img.shields.io/badge/License-MIT-orange.svg)](LICENSE)
[![Brand Guidelines](https://img.shields.io/badge/Brand-FerrousPanel%20%26%20FerrousX-EA580C)](branding/BRAND.md)
[![Rust: 1.89+](https://img.shields.io/badge/Rust-1.89%2B-dea584.svg)](Cargo.toml)
[![OS: Ubuntu 22.04 / 24.04 LTS](https://img.shields.io/badge/Ubuntu-22.04%20%7C%2024.04%20LTS-E95420.svg)](install.sh)

Open-source, 100% pure-Rust Ubuntu 22.04 / 24.04 LTS VPS Control Panel (`ferrous-panel` + optional `ferrousx-bin`).

- **100% Pure-Rust & Full-Stack Zero-Node.js (Panel UI + Deployed Apps)**: The native web UI (`crates/ferrous-panel/src/ui/assets/`) is embedded directly into `ferrous-panel` with zero Node.js dependency. Deployed website/app source code (Vite/React/Vue, Next.js, Nuxt, SvelteKit, Astro, Remix, NestJS, ElysiaJS, Deno 2, PHP/Laravel + Vite, raw TS/JSX, and Tailwind CSS — from Git or uploaded via File Manager) is also built and run **without installing Node.js** using **Bun + Tailwind CSS v4 Oxide + POSIX compatibility shims** (`node`, `npm`, `npx`, `pnpm`, `yarn`, `bunx` → `bun`). (`src/` and `server.ts` are strictly dev/preview only and never enter production.)
- **Internet-Ready & Secure-by-Default Installer (`install.sh`)**: Exposes the panel directly over the internet (`0.0.0.0:8443`) with **mandatory automatic native Rustls HTTPS** (ECDSA P-256 X.509v3 SAN certificate, `0600` private key), `HttpOnly; Secure; SameSite=Strict` cookies, `HSTS`, `X-CSRF-Token`, UFW (`default deny incoming`), and Fail2ban enabled out-of-the-box — while keeping internal workers and databases strictly on `127.0.0.1`. Pass `--local-only` if you prefer loopback-only SSH tunnel access.
- **Hardened Rust Core (`#![forbid(unsafe_code)]`)**: Workspace-wide `#![forbid(unsafe_code)]`, strict Clippy denies (`unwrap_used`, `expect_used`, `panic`, `await_holding_lock`), release `overflow-checks = true`, SHA-256 release verification (`SHA256SUMS.txt`), `execve` allowlisted process execution with `env_clear()`, and zero fabricated telemetry (`GET /api/capabilities`).

---

## 1-Command Installation (Ubuntu 22.04 / 24.04 LTS)

### Option A — Default Internet-Ready HTTPS Install (Nginx Engine, `https://<VPS_IP>:8443/panel`)
```bash
curl -fsSL https://raw.githubusercontent.com/Ferrous-panel/Ferrous-Panel/main/install.sh | sudo bash
```

What `install.sh` configures automatically:
- **Publicly reachable & encrypted**: Websites on `:80` / `:443`, Panel + Database Studios (`/FPDatabase/`, `/phpmyadmin/`, `/pgadmin/`) on `https://<VPS_IP>:8443` with an auto-generated ECDSA P-256 SAN TLS certificate (`0600` key) and `FERROUS_SECURE_COOKIE=true`.
- **Upgrade to trusted Let's Encrypt SSL** for your panel domain anytime:
  ```bash
  sudo fp ssl panel.yourdomain.com
  ```
- **Strictly loopback-only (blocked from internet by UFW)**: Internal PMA gateway (`127.0.0.1:888`), phpMyAdmin worker (`127.0.0.1:18889`, protected by `FERROUS_PMA_PROXY_TOKEN`), pgAdmin 4 worker (`127.0.0.1:18890`), FerrousX UDS (`/run/ferrousx/panel-admin.sock` `0600`), MariaDB (`3306`), and PostgreSQL (`5432`).

### Option B — Pure-Rust Web Stack (FerrousX Engine: HTTP/1.1 + HTTP/2 + TLS)
```bash
curl -fsSL https://raw.githubusercontent.com/Ferrous-panel/Ferrous-Panel/main/install.sh | sudo bash -s -- --engine ferrousx
```

### Option C — Private Loopback-Only Install (SSH Tunnel / External Reverse Proxy)
```bash
curl -fsSL https://raw.githubusercontent.com/Ferrous-panel/Ferrous-Panel/main/install.sh | sudo bash -s -- --local-only
# Then connect over SSH tunnel:
ssh -N -L 8443:127.0.0.1:8443 root@<VPS_IP>
```

### Custom Options, Update & Uninstall
```bash
# Custom domain, port, entrance, and secure password input (never pass passwords as CLI flags):
curl -fsSL https://raw.githubusercontent.com/Ferrous-panel/Ferrous-Panel/main/install.sh | sudo bash -s -- \
  --domain panel.yourdomain.com --port 8443 --entrance /admin --admin-pass-stdin

# Fast prebuilt binary mode (enforces verified SHA256SUMS.txt):
curl -fsSL https://raw.githubusercontent.com/Ferrous-panel/Ferrous-Panel/main/install.sh | sudo bash -s -- --prebuilt-binary

# 1-Command In-Place Update (auto-upgrades public HTTP panels to native Rustls HTTPS):
curl -fsSL https://raw.githubusercontent.com/Ferrous-panel/Ferrous-Panel/main/update.sh | sudo bash

# Sync / Update FerrousX (`ferrousx-bin` + `ferrousx-ctl` + `ferrousx.env`):
curl -fsSL https://raw.githubusercontent.com/Ferrous-panel/Ferrous-Panel/main/update.sh | sudo bash -s -- --ferrousx

# 1-Command Uninstall (preserves /www/wwwroot & databases):
curl -fsSL https://raw.githubusercontent.com/Ferrous-panel/Ferrous-Panel/main/uninstall.sh | sudo bash
```

---

## Security Architecture (Defense-in-Depth)

| Layer | Protection |
| :--- | :--- |
| **Transport & TLS** | Native Rustls HTTPS (`h2`, `http/1.1`) via `rustls::pki_types` (512 KiB PEM cap), fail-closed if configured cert/key is invalid, automatic `Strict-Transport-Security`, `X-Content-Type-Options: nosniff`, `X-Frame-Options` (`DENY` / `SAMEORIGIN` on embedded DB studios), and strict CSP. |
| **Auth, Sessions & CSRF** | Argon2id (`0600` hash file), 32-byte `OsRng` tokens stored as SHA-256 hashes in SQLite, `subtle` constant-time checks, `ZeroizeOnDrop` secret wrappers, `HttpOnly; Secure; SameSite=Strict` cookies, server-issued `X-CSRF-Token` verified on cookie mutations, strict same-origin `Origin` check (supports both HTTP/1.1 `Host` and HTTP/2 `:authority`), and bounded per-IP login rate limiting (`5` failures / `15m` -> `429`). |
| **Network & Proxy Trust** | Explicit `FERROUS_TRUSTED_PROXIES` (`127.0.0.1,::1` default) — untrusted `X-Forwarded-For`, `X-Forwarded-Proto`, `X-Forwarded-Host`, and `Proxy:` (Httpoxy) headers are ignored across both `ferrous-panel` and `ferrousx`. Live `allowedAdminIps` IPv4/IPv6 CIDR enforcement in middleware (loopback anti-lockout preserved). |
| **Process & Config Isolation** | Allowlisted `execve` binaries only (no shell interpolation), `Command::env_clear()` with minimal safe env, `--` argument-injection separation, process-group timeout termination, Nginx/FerrousX/Cron/DNS directive injection validators, and systemd hardening (`NoNewPrivileges`, `PrivateTmp`, `ProtectKernelTunables`, `ProtectControlGroups`, `RestrictSUIDSGID`, `LockPersonality`). App secrets isolated in `0600` `EnvironmentFile=-`. |
| **File Manager Anti-TOCTOU** | Directory-descriptor confinement via `cap-std` (`openat` / no symlink escape) rooted under `/www/wwwroot`, SSRF-hardened `remote-download` (DNS pinning + blocking loopback/RFC1918/CGNAT/metadata/obfuscated IPs), and ZIP/TAR extraction with symlink/hardlink/device rejection plus entry-count, total-size, and zip-bomb ratio limits. |
| **Error & Secret Hygiene** | Structured `requestId` error responses without leaking internal paths/commands to clients; secrets redacted in `Debug` impls, API responses, and audit logs. |

---

## Core Features (Production Ready on Ubuntu 22.04 / 24.04)

1. **Authentication, Live Capabilities (`GET /api/capabilities`) & Audit Log**
   - Full session lifecycle, credential rotation (revokes all active sessions), live host capability matrix (`ready | degraded | unavailable | experimental`), and persistent security audit log.
2. **Websites & Dual Web Server Engine (`nginx` ⇄ `ferrousx`)**
   - `static_spa`, `reverse_proxy` (with WebSockets), and `php_fpm`.
   - Per-site settings enforced on both engines: `rateLimitRps`, `redirects`, `hotlinkProtection`, `directoryAuth` (`$apr1$` htpasswd), and `websocketEnabled`.
   - Zero-port-overlap engine switching with HTTP verification and automatic rollback on failure; FerrousX UDS Admin IPC (`/run/ferrousx/panel-admin.sock`) with `SO_PEERCRED` + 256-bit token auth and zero-downtime RCU reload.
3. **SSL Certificates (Panel Native TLS + Let's Encrypt / Certbot)**
   - Automatic native Rustls HTTPS for the Panel on `:8443` + Let's Encrypt HTTP-01 webroot provisioning (`/www/acme`), live X.509 expiry parsing, and systemd auto-renewal timers with `--deploy-hook`.
4. **Applications, Full-Stack Zero-Node Build/Runtime & Systemd Services (`/api/apps*`)**
   - Git deploy with strict `--` flag-injection and `protocol.file.allow=never` guards, `.service` unit management, isolated `0600` `EnvironmentFile=-` secrets, async Tokio health checks, and `journalctl` diagnostics.
   - **Zero-Node Source Inspector & 1-Click Builder** (`GET /api/apps/{id}/zero-node`, `POST /api/apps/{id}/zero-node/build`, plus File Manager `⚡ Zero-Node Build` button): auto-detects `package.json`, monorepo `runSubDir`, PHP/Laravel + Vite, Tailwind CSS v4 Oxide, raw TS/JSX, and Deno 2; translates `npm`/`pnpm`/`yarn`/`npx`/`node`/`tsx` build & start commands to Bun without shell interpolation; installs `/usr/local/lib/ferrous-zero-node/bin/{node,npm,npx,pnpm,yarn,bunx}` shims; and automatically refreshes static vhost `root` and SSR systemd `ExecStart` + `/tmp` Bun cache env after every build.
5. **File Manager v2.0 (`/api/files*`)**
   - `cap-std` confined file browser, editor, upload/download, permissions, search, archive compress/extract (anti-zip-slip & anti-zip-bomb), SSRF-hardened remote download, and 1-click **⚡ Zero-Node Build** right after uploading/extracting source archives.
6. **Databases (`MariaDB`, `PostgreSQL`, `SQLite 3 WAL`) & Tri-Mode SQL Studios**
   - Provisions databases/users, schemas, SQL execution, and dumps with credentials piped over `stdin` (never argv/logs) and strict identifier quoting.
   - **FPSql & Database** (`/FPDatabase/` — 100% Pure-Rust SQL Studio), **Myphpadmin 5.2.3** (`/phpmyadmin/` — isolated `ferrous-pma` worker with proxy token), and **pgAdmin 4** (`/pgadmin/` — HTTP/2 cookie coalescing + Gunicorn proxy), all gated behind Panel cryptographic authentication and optional IPv4/IPv6 CIDR allowlists.
7. **Firewall (`UFW`), Fail2ban & SSH Hardening (`/api/security*`, `/api/ssh*`)**
   - Live `ufw status numbered` management with anti-lockout guard for active SSH/Panel ports, Fail2ban ban/unban, OpenSSH `sshd -t` validation + rollback, Ed25519 keygen, and read-only WebSSH allowlist.
8. **Multi-PHP FPM, Mail Server (Postfix/Dovecot), Optimizer, Cron & Zstd Backups**
   - Multi-PHP (`8.4/8.3/8.2/8.1/7.4`), OpenSSL RSA-2048 DKIM (`0600`) + live `dig` SPF/DKIM/DMARC verification, allowlisted `sysctl` optimizer with rollback, allowlisted `crontab` management, and SHA-256 verified `.tar.zst` backups.
9. **FerrousCMS 1-Click Integration (`tpl-ferrous-cms`, `pkg-ferrous-cms`, `/api/apps/{id}/cms/*`)**
   - Provisions **[FerrousCMS](https://github.com/Ferrous-panel/FerrousCMS)** (`news`, `shop` with VietQR, `company`, `portfolio`) with a dedicated non-root Linux system user per site (`fcms_<slug>`), hardened `ProtectSystem=strict` systemd unit, PostgreSQL 17 or SQLite 3 WAL (`DATABASE_URL` isolated in `0600` `EnvironmentFile`, initial admin password passed strictly via STDIN), selectable **FerrousX** or **Nginx 1.26** reverse proxy + SSL, plus live `/healthz` probe, SHA-256 `.tar.zst` backup, migration/update, and clean uninstall.

---

## Optional / Disabled-by-Default Subsystems

Subsystems requiring optional host runtimes or unsafe host execution are honestly reported in `GET /api/capabilities` and never simulated:

- **Polyglot FFI Compiler (`polyglot_ffi`)**: **Disabled by default (`HTTP 501 Not Implemented`)** to prevent unsandboxed remote compilation/execution on the VPS.
- **WAF / UFW Rule Toggle Stubs**: Explicitly return **`HTTP 501 Not Implemented`** and are labeled as unimplemented on the UI.
- **Edge Cloud (`edge_cloud_wasi`, `edge_cloud_oci`, `edge_cloud_wireguard`)**: Requires `wasmtime`, `podman`/`docker`, or `wireguard-tools` (`wg`); returns `HTTP 409 Conflict` with install hints when absent.
- **eBPF / XDP Anti-DDoS (`ebpf_xdp`)**: Currently scoped to `sysctl` SYN-flood/network hardening and Layer-7 rate limits; native kernel XDP bytecode attachment is experimental.

---

## Built-in Terminal CLI (`fp`)

`fp` and `ferrous` are symlinks to `/usr/local/bin/ferrous-panel`:

```bash
fp                        # Interactive management menu
fp status                 # Show bind addr, HTTPS/TLS state, URLs, web engine & credentials path
fp ssl [domain]           # Issue/renew Panel HTTPS TLS (Let's Encrypt or ECDSA P-256 SAN self-signed)
fp bind <0.0.0.0|127.0.0.1> # Switch public (auto-enables HTTPS + UFW) or local-only bind
fp port <PORT>            # Update FERROUS_PORT in panel.env & open UFW port
fp entrance <PATH>        # Update security entrance path (e.g. /admin)
fp passwd                 # Update Admin password (Argon2id 0600) or pass --generate
fp restart / stop / start # Control ferrous-panel.service
fp repair / check         # Validate active web config, systemd units & reload
fp logs                   # Show journalctl logs for ferrous-panel.service
fp webserver              # View or switch active engine (`fp webserver nginx|ferrousx`)
```

---

## Verification & Testing

```bash
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace -- --test-threads=1
cargo build --release --workspace --locked

# Shell script syntax check:
bash -n install.sh update.sh uninstall.sh scripts/smoke-test.sh

# Full Ubuntu 24.04 end-to-end smoke & security verification:
sudo bash scripts/smoke-test.sh
```

---

## Repository Structure

```text
├── Cargo.toml                         # Rust 1.89+ Workspace (ferrous-panel + ferrousx, overflow-checks)
├── branding/                          # FerrousPanel & FerrousX SVG/PNG/ICO brand assets & BRAND.md
├── crates/
│   ├── ferrous-panel/                 # Control plane daemon, API, auth, modules, fp CLI & Native UI
│   │   ├── src/ui/assets/             # Pure-Rust embedded Native UI (HTML/CSS/ES6, zero Node.js)
│   │   └── tests/                     # Auth, contract, webserver, modules, proptest & security_audit_regressions
│   └── ferrousx/                      # Standalone HTTP/HTTPS/FastCGI/WS Rust web server + UDS IPC
│       └── tests/                     # Server, ipc_and_site_features & security_regressions E2E tests
├── scripts/
│   ├── panel.env.example              # Production public-HTTPS template (0.0.0.0:8443 + Rustls TLS)
│   └── smoke-test.sh                  # Ubuntu 24.04 smoke & security verification suite (HTTP & HTTPS)
├── install.sh / update.sh / uninstall.sh
└── .github/workflows/ci-release.yml   # Workspace clippy/test, Ubuntu 24.04 smoke test & tag-only releases
```

## License

[MIT License](LICENSE)
