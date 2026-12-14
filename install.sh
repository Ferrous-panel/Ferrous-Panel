#!/usr/bin/env bash
# ==============================================================================
# FerrousPanel — 1-Command Open-Source Installer (Ubuntu 22.04 / 24.04 LTS)
#
# Automatically:
#   1. Provisions a 2GB /swapfile if RAM < 4GB and no swap is active (OOM guard)
#   2. Installs system packages + Rust stable (1.89+) toolchain (rustup + cargo)
#   3. Fetches prebuilt static UI (dist/) & compiles ferrous-panel via Cargo
#      (zero Node.js or npm needed on the VPS; embeds dist/ via rust-embed)
#   4. Configures Nginx or FerrousX, Argon2id 0600 credentials, systemd & UFW
#
# 1-Command Install (default Nginx engine):
#   curl -fsSL https://raw.githubusercontent.com/Ferrous-panel/Ferrous-Panel/main/install.sh | sudo bash
#
# 1-Command Install with FerrousX (Pure-Rust HTTP/HTTPS/FastCGI/WS engine):
#   curl -fsSL https://raw.githubusercontent.com/Ferrous-panel/Ferrous-Panel/main/install.sh | sudo bash -s -- --engine ferrousx
# ==============================================================================
set -euo pipefail

BOLD='\033[1m'
RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
BLUE='\033[0;34m'
CYAN='\033[0;36m'
NC='\033[0m'

REPO_SLUG="${FERROUS_REPO:-Ferrous-panel/Ferrous-Panel}"
GIT_BRANCH="${FERROUS_BRANCH:-main}"
FERROUSX_REPO="${FERROUSX_REPO:-Ferrous-panel/FerrousX}"
FERROUSX_BRANCH="${FERROUSX_BRANCH:-main}"
RELEASE_TAG="${FERROUS_VERSION:-latest}"
RUST_TOOLCHAIN="${FERROUS_RUST_VERSION:-stable}"
PANEL_BIND="${FERROUS_BIND:-0.0.0.0}"
ALLOW_INSECURE_HTTP=false
PANEL_PORT="${FERROUS_PORT:-8443}"
SECURITY_ENTRANCE="${FERROUS_SECURITY_ENTRANCE:-/panel}"
ADMIN_USER="${FERROUS_ADMIN_USER:-admin_ferrous}"
ADMIN_USER_EXPLICIT=false
CUSTOM_ADMIN_PASS=""
CUSTOM_DOMAIN="${FERROUS_CUSTOM_DOMAIN:-}"
WEB_ENGINE="${FERROUS_ENGINE:-nginx}"
INTERACTIVE_MODE=false
UNATTENDED_MODE=false
AUTO_SWAP=true
PREBUILT_BINARY_ONLY=false
INSTALL_JS_TOOLCHAIN=true
INSECURE_SKIP_VERIFY=false

DATA_DIR="/var/lib/ferrous-panel"
ENV_FILE="/etc/ferrous-panel/panel.env"
FERROUSX_ENV_FILE="/etc/ferrousx/ferrousx.env"
FERROUSX_ADMIN_TOKEN_FILE="/etc/ferrousx/admin.token"
WWWROOT="/www/wwwroot"
BACKUPS_DIR="/var/backups/ferrous-panel"
SRC_DIR="/usr/local/src/ferrous-panel"
FERROUSX_SRC_DIR="/usr/local/src/ferrousx"
BIN_PANEL="/usr/local/bin/ferrous-panel"
BIN_FERROUSX="/usr/local/bin/ferrousx-bin"
BIN_FERROUSX_CTL="/usr/local/bin/ferrousx-ctl"

usage() {
  cat <<'EOF_HELP'
FerrousPanel 1-Command Installer (Ubuntu 22.04 / 24.04 LTS)

Usage:
  curl -fsSL https://raw.githubusercontent.com/Ferrous-panel/Ferrous-Panel/main/install.sh | sudo bash
  curl -fsSL https://raw.githubusercontent.com/Ferrous-panel/Ferrous-Panel/main/install.sh | sudo bash -s -- [OPTIONS]

Options:
  --engine <nginx|ferrousx>   Frontend web server engine (default: nginx)
  --bind <IP>                 Listen address (default: 0.0.0.0 with auto native Rustls HTTPS)
  --local-only                Bind strictly to 127.0.0.1 (access via SSH tunnel or reverse proxy)
  --allow-insecure-http       Allow unencrypted HTTP on public bind if TLS cert is disabled (NOT recommended)
  --port <PORT>               Listen TCP port 1..65535 (default: 8443)
  --entrance <PATH>           Security entrance path (default: /panel)
  --admin-user <USER>         Initial admin username (default: admin_ferrous)
  --admin-pass-stdin          Read initial admin password from stdin (1 line, 8..=256 chars)
  --admin-pass-file <PATH>    Read initial admin password from 0600 regular file
  --domain <DOMAIN>           Optional custom panel domain
  --branch <BRANCH>           Git branch to build from (default: main)
  --version <TAG|latest>      GitHub Release version tag (default: latest)
  --prebuilt-binary           Download prebuilt binary instead of compiling with Cargo
  --insecure-skip-verify      Bypass SHA-256 verification on downloaded release/tool binaries (NOT recommended)
  --no-js-toolchain           Skip installing Zero-Node.js JS/CSS binaries (bun + tailwindcss)
  --no-swap                   Do not auto-create 2GB /swapfile on low-RAM VPS
  --interactive               Prompt interactively for engine and admin account setup
  -y, --yes, --unattended     Skip interactive prompts (auto-generate credentials)
  -h, --help                  Show this help message
EOF_HELP
}

ADMIN_PASS_STDIN=false
ADMIN_PASS_FILE="${FERROUS_ADMIN_PASS_FILE:-}"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --admin-pass|--password|--sql-pass)
      echo -e "${RED}[ERROR] Passing passwords via CLI flags (--admin-pass/--password) is forbidden: visible in ps and shell history.${NC}" >&2
      echo -e "${YELLOW}Use --admin-pass-stdin, --admin-pass-file <0600-file>, FERROUS_ADMIN_PASS_FILE, or auto-generated OsRng password.${NC}" >&2
      echo -e "${YELLOW}Use 'sudo fp passwd' after installation to change it interactively.${NC}" >&2
      exit 1
      ;;
    --admin-pass-stdin) ADMIN_PASS_STDIN=true; shift ;;
    --admin-pass-file) ADMIN_PASS_FILE="$2"; shift 2 ;;
    --admin-user) ADMIN_USER="$2"; ADMIN_USER_EXPLICIT=true; shift 2 ;;
    --bind) PANEL_BIND="$2"; shift 2 ;;
    --local-only) PANEL_BIND="127.0.0.1"; shift ;;
    --allow-insecure-http) ALLOW_INSECURE_HTTP=true; shift ;;
    --port) PANEL_PORT="$2"; shift 2 ;;
    --entrance) SECURITY_ENTRANCE="$2"; shift 2 ;;
    --domain|--custom-domain) CUSTOM_DOMAIN="$2"; shift 2 ;;
    --engine) WEB_ENGINE="$2"; shift 2 ;;
    --branch) GIT_BRANCH="$2"; shift 2 ;;
    --version) RELEASE_TAG="$2"; shift 2 ;;
    --prebuilt-binary) PREBUILT_BINARY_ONLY=true; shift ;;
    --insecure-skip-verify) INSECURE_SKIP_VERIFY=true; shift ;;
    --no-js-toolchain) INSTALL_JS_TOOLCHAIN=false; shift ;;
    --no-swap) AUTO_SWAP=false; shift ;;
    --interactive) INTERACTIVE_MODE=true; UNATTENDED_MODE=false; shift ;;
    -y|--yes|--unattended) INTERACTIVE_MODE=false; UNATTENDED_MODE=true; shift ;;
    -h|--help) usage; exit 0 ;;
    *)
      echo -e "${RED}[ERROR] Unknown option: $1${NC}" >&2
      usage >&2
      exit 1
      ;;
  esac
done

case "${REPO_SLUG}" in
  Ferrous-panel/Ferrous-Panel) ;;
  *)
    echo -e "${RED}[ERROR] Untrusted FERROUS_REPO '${REPO_SLUG}' rejected (allowed: Ferrous-panel/Ferrous-Panel).${NC}" >&2
    exit 1
    ;;
esac
case "${FERROUSX_REPO}" in
  Ferrous-panel/FerrousX) ;;
  *)
    echo -e "${RED}[ERROR] Untrusted FERROUSX_REPO '${FERROUSX_REPO}' rejected (allowed: Ferrous-panel/FerrousX).${NC}" >&2
    exit 1
    ;;
esac
for _br in "${GIT_BRANCH}" "${FERROUSX_BRANCH}"; do
  if ! [[ "${_br}" =~ ^[A-Za-z0-9._/-]{1,64}$ ]] || [[ "${_br}" == -* ]] || [[ "${_br}" == *".."* ]]; then
    echo -e "${RED}[ERROR] Invalid Git branch name '${_br}'.${NC}" >&2
    exit 1
  fi
done

if [ "${ADMIN_PASS_STDIN}" = true ]; then
  if [ -t 0 ]; then
    read -rsp "Enter Admin password via stdin (8..=256 chars): " _stdin_pass
    echo "" >&2
  else
    IFS= read -r _stdin_pass || true
  fi
  if [ "${#_stdin_pass}" -lt 8 ] || [ "${#_stdin_pass}" -gt 256 ]; then
    echo -e "${RED}[ERROR] Password read from --admin-pass-stdin must be 8..=256 characters.${NC}" >&2
    unset _stdin_pass
    exit 1
  fi
  CUSTOM_ADMIN_PASS="${_stdin_pass}"
  unset _stdin_pass
elif [ -n "${ADMIN_PASS_FILE}" ]; then
  if [ -L "${ADMIN_PASS_FILE}" ] || [ ! -f "${ADMIN_PASS_FILE}" ]; then
    echo -e "${RED}[ERROR] --admin-pass-file '${ADMIN_PASS_FILE}' must be a regular non-symlink file.${NC}" >&2
    exit 1
  fi
  _fmode="$(stat -c '%a' "${ADMIN_PASS_FILE}" 2>/dev/null || echo '777')"
  if [ "${_fmode}" != "600" ] && [ "${_fmode}" != "400" ]; then
    echo -e "${YELLOW}[WARNING] Password file '${ADMIN_PASS_FILE}' permissions ${_fmode} are broader than 0600; tightening to 0600.${NC}" >&2
    chmod 0600 "${ADMIN_PASS_FILE}" 2>/dev/null || true
  fi
  _file_pass="$(head -n 1 "${ADMIN_PASS_FILE}" | tr -d '\r\n')"
  if [ "${#_file_pass}" -lt 8 ] || [ "${#_file_pass}" -gt 256 ]; then
    echo -e "${RED}[ERROR] Password in '${ADMIN_PASS_FILE}' must be 8..=256 characters.${NC}" >&2
    unset _file_pass
    exit 1
  fi
  CUSTOM_ADMIN_PASS="${_file_pass}"
  unset _file_pass
elif [ -n "${FERROUS_ADMIN_PASS:-}" ]; then
  echo -e "${YELLOW}[WARNING] Reading password from FERROUS_ADMIN_PASS env var (prefer --admin-pass-file 0600 or --admin-pass-stdin).${NC}" >&2
  if [ "${#FERROUS_ADMIN_PASS}" -lt 8 ] || [ "${#FERROUS_ADMIN_PASS}" -gt 256 ]; then
    echo -e "${RED}[ERROR] FERROUS_ADMIN_PASS must be 8..=256 characters.${NC}" >&2
    unset FERROUS_ADMIN_PASS
    exit 1
  fi
  CUSTOM_ADMIN_PASS="${FERROUS_ADMIN_PASS}"
  unset FERROUS_ADMIN_PASS
fi

if ! [[ "${PANEL_BIND}" =~ ^[0-9a-fA-F.:]+$ ]]; then
  echo -e "${RED}[ERROR] Invalid --bind address '${PANEL_BIND}'.${NC}" >&2
  exit 1
fi
if [ "${PANEL_BIND}" != "127.0.0.1" ] && [ "${PANEL_BIND}" != "::1" ] && [ "${ALLOW_INSECURE_HTTP}" = true ]; then
  echo -e "${YELLOW}[WARNING] --allow-insecure-http enabled on public bind ${PANEL_BIND}:${PANEL_PORT}; traffic will NOT be TLS-encrypted unless fronted by an HTTPS reverse proxy.${NC}" >&2
fi

if [ "$(id -u)" -ne 0 ]; then
  echo -e "${RED}[ERROR] install.sh must be run as root (use sudo).${NC}" >&2
  exit 1
fi

if ! [[ "${PANEL_PORT}" =~ ^[0-9]+$ ]] || [ "${PANEL_PORT}" -lt 1 ] || [ "${PANEL_PORT}" -gt 65535 ]; then
  echo -e "${RED}[ERROR] Invalid --port '${PANEL_PORT}' (expected integer 1..65535; default: 8443).${NC}" >&2
  exit 1
fi
if [ "${PANEL_PORT}" -eq 80 ] || [ "${PANEL_PORT}" -eq 443 ]; then
  echo -e "${RED}[ERROR] Port ${PANEL_PORT} is reserved exclusively for websites served by Nginx/FerrousX.${NC}" >&2
  echo -e "${YELLOW}Choose a dedicated control-plane port for FerrousPanel (default: 8443).${NC}" >&2
  exit 1
fi

if [ ! -f /etc/os-release ]; then
  echo -e "${RED}[ERROR] Missing /etc/os-release; Ubuntu 22.04/24.04 LTS required.${NC}" >&2
  exit 1
fi
. /etc/os-release
echo -e "${BLUE}[*] Detected OS: ${PRETTY_NAME:-${ID:-linux} ${VERSION_ID:-}}${NC}"

ARCH_RAW="$(uname -m)"
case "$ARCH_RAW" in
  x86_64|amd64) ARCH="x86_64" ;;
  aarch64|arm64) ARCH="aarch64" ;;
  *)
    echo -e "${RED}[ERROR] Unsupported CPU architecture: ${ARCH_RAW} (supported: x86_64, aarch64)${NC}" >&2
    exit 1
    ;;
esac

detect_local_ip() {
  local ip=""
  ip="$(ip -4 route get 1.1.1.1 2>/dev/null | awk '{for(i=1;i<=NF;i++) if($i=="src") {print $(i+1); exit}}' || true)"
  if [ -z "$ip" ]; then
    ip="$(hostname -I 2>/dev/null | awk '{print $1}' || true)"
  fi
  echo "${ip:-127.0.0.1}"
}

detect_public_ip() {
  local ip=""
  for url in "https://api.ipify.org" "https://ifconfig.me/ip" "https://ipv4.icanhazip.com"; do
    ip="$(curl -4 -fsS --connect-timeout 2 --max-time 3 "$url" 2>/dev/null | tr -d '[:space:]' || true)"
    if [[ "$ip" =~ ^[0-9]{1,3}(\.[0-9]{1,3}){3}$ ]]; then
      echo "$ip"
      return 0
    fi
  done
  detect_local_ip
}

VPS_LOCAL_IP="$(detect_local_ip)"
VPS_PUBLIC_IP="$(detect_public_ip)"
echo -e "${BLUE}[*] Detected VPS IP: ${BOLD}${VPS_PUBLIC_IP}${NC}${BLUE} (Local: ${VPS_LOCAL_IP})${NC}"

HAS_TTY=false
if [ -r /dev/tty ] && [ -w /dev/tty ]; then
  HAS_TTY=true
fi

if [ "$INTERACTIVE_MODE" = true ] && [ "$HAS_TTY" = true ]; then
  echo ""
  echo -e "${BOLD}Select Frontend Web Server Engine:${NC}"
  echo "  1) nginx    (apt install nginx)"
  echo "  2) ferrousx (Pure-Rust HTTP/HTTPS/FastCGI/WebSocket binary)"
  read -t 15 -rp "Choose [1/2, default ${WEB_ENGINE}]: " engine_choice </dev/tty || true
  case "${engine_choice:-}" in
    1|nginx) WEB_ENGINE="nginx" ;;
    2|ferrousx) WEB_ENGINE="ferrousx" ;;
  esac
fi

if [ "$UNATTENDED_MODE" = false ] && [ "$HAS_TTY" = true ]; then
  if [ "$ADMIN_USER_EXPLICIT" = false ] && [ -z "${FERROUS_ADMIN_USER:-}" ]; then
    echo ""
    echo -e "${CYAN}${BOLD}[*] Admin Account Setup (press Enter to use defaults / auto-generate):${NC}"
    read -t 15 -rp "  Admin username [${ADMIN_USER}] (15s timeout): " input_user </dev/tty || true
    input_user="$(echo "${input_user:-}" | tr -d '[:space:]')"
    if [ -n "$input_user" ]; then
      if [[ "$input_user" =~ ^[A-Za-z0-9_-]{3,64}$ ]]; then
        ADMIN_USER="$input_user"
      else
        echo -e "${YELLOW}[!] Invalid username '${input_user}' (must be 3..=64 chars [A-Za-z0-9_-]); keeping '${ADMIN_USER}'.${NC}"
      fi
    fi

    if [ ! -f "${DATA_DIR}/admin.credentials.json" ]; then
      read -t 15 -rsp "  Admin password (8+ chars, Enter = auto-generate 24-char OsRng password): " input_pass </dev/tty || true
      echo "" >/dev/tty 2>/dev/null || true
      if [ -n "${input_pass:-}" ]; then
        if [ "${#input_pass}" -ge 8 ] && [ "${#input_pass}" -le 256 ]; then
          read -t 15 -rsp "  Confirm Admin password: " confirm_pass </dev/tty || true
          echo "" >/dev/tty 2>/dev/null || true
          if [ "$input_pass" = "${confirm_pass:-}" ]; then
            CUSTOM_ADMIN_PASS="$input_pass"
            echo -e "${GREEN}[+] Custom Admin password accepted (will be hashed with Argon2id 0600).${NC}"
          else
            echo -e "${YELLOW}[!] Passwords did not match; falling back to auto-generated OsRng password.${NC}"
          fi
        else
          echo -e "${YELLOW}[!] Password must be 8..=256 chars; falling back to auto-generated OsRng password.${NC}"
        fi
      fi
    fi
  fi
fi

WEB_ENGINE="$(echo "$WEB_ENGINE" | tr '[:upper:]' '[:lower:]')"
if [[ "$WEB_ENGINE" != "nginx" && "$WEB_ENGINE" != "ferrousx" ]]; then
  echo -e "${RED}[ERROR] --engine must be 'nginx' or 'ferrousx' (got '${WEB_ENGINE}').${NC}" >&2
  exit 1
fi

if ! [[ "$PANEL_PORT" =~ ^[0-9]+$ ]] || [ "$PANEL_PORT" -lt 1 ] || [ "$PANEL_PORT" -gt 65535 ]; then
  echo -e "${RED}[ERROR] Invalid --port '${PANEL_PORT}' (expected 1..=65535).${NC}" >&2
  exit 1
fi

if [ "$RELEASE_TAG" = "latest" ]; then
  RELEASE_BASE="https://github.com/${REPO_SLUG}/releases/latest/download"
else
  RELEASE_BASE="https://github.com/${REPO_SLUG}/releases/download/${RELEASE_TAG}"
fi

# ==============================================================================
# [1/7] Memory & 2GB Swap Protection (prevents Cargo OOM on 1GB-2GB RAM VPS)
# ==============================================================================
echo -e "${BLUE}[1/7] Checking system memory & swap protection...${NC}"
MEM_TOTAL_KB="$(awk '/^MemTotal:/ {print $2}' /proc/meminfo 2>/dev/null || echo 4194304)"
SWAP_TOTAL_KB="$(awk '/^SwapTotal:/ {print $2}' /proc/meminfo 2>/dev/null || echo 0)"
MEM_TOTAL_MB=$((MEM_TOTAL_KB / 1024))
SWAP_TOTAL_MB=$((SWAP_TOTAL_KB / 1024))

if [ "$AUTO_SWAP" = true ] && [ "$MEM_TOTAL_MB" -lt 3800 ] && [ "$SWAP_TOTAL_MB" -lt 512 ]; then
  if [ ! -f /swapfile ]; then
    echo -e "${CYAN}[*] Low RAM detected (${MEM_TOTAL_MB} MB) with no active swap. Creating 2GB /swapfile to prevent Cargo OOM...${NC}"
    if fallocate -l 2G /swapfile 2>/dev/null || dd if=/dev/zero of=/swapfile bs=1M count=2048 status=none 2>/dev/null; then
      chmod 0600 /swapfile
      mkswap /swapfile >/dev/null 2>&1 || true
      swapon /swapfile >/dev/null 2>&1 || true
      if ! grep -q '^/swapfile ' /etc/fstab 2>/dev/null; then
        echo '/swapfile none swap sw 0 0' >> /etc/fstab
      fi
      echo -e "${GREEN}[+] Activated 2GB /swapfile.${NC}"
    else
      echo -e "${YELLOW}[!] Could not allocate /swapfile (container/filesystem limit); continuing...${NC}"
    fi
  else
    swapon /swapfile >/dev/null 2>&1 || true
  fi
else
  echo -e "${CYAN}[*] Memory OK (RAM=${MEM_TOTAL_MB} MB, Swap=${SWAP_TOTAL_MB} MB).${NC}"
fi

# ==============================================================================
# [2/7] System Dependencies & Automated Rust / Cargo (1.89+ / stable) Installation
# ==============================================================================
echo -e "${BLUE}[2/7] Installing system packages & build utilities (zero Node.js on VPS)...${NC}"
export DEBIAN_FRONTEND=noninteractive
apt-get update -y -q
CORE_PKGS=(
  ca-certificates curl git build-essential pkg-config libssl-dev
  tar zstd zip unzip openssl ufw fail2ban certbot wireguard-tools podman
)
if [ "$WEB_ENGINE" = "nginx" ]; then
  CORE_PKGS+=(nginx)
fi
apt-get install -y -q "${CORE_PKGS[@]}"

export RUSTUP_HOME="${RUSTUP_HOME:-/root/.rustup}"
export CARGO_HOME="${CARGO_HOME:-/root/.cargo}"
export PATH="${CARGO_HOME}/bin:${PATH}"

ensure_cargo_installed() {
  local need_install=false
  local min_ver_code=189
  if ! command -v cargo >/dev/null 2>&1 || ! command -v rustc >/dev/null 2>&1; then
    need_install=true
  else
    local ver_code
    ver_code="$(rustc --version | awk '{print $2}' | awk -F'.' '{print ($1 * 100) + $2}' 2>/dev/null || echo 0)"
    if [ "${ver_code:-0}" -lt "${min_ver_code}" ]; then
      echo -e "${YELLOW}[!] Existing $(rustc --version) is older than required Rust 1.89+; upgrading to ${RUST_TOOLCHAIN}...${NC}"
      need_install=true
    fi
  fi

  if [ "$need_install" = true ]; then
    if command -v rustup >/dev/null 2>&1; then
      echo -e "${BLUE}[*] Upgrading Rust toolchain to ${RUST_TOOLCHAIN} via rustup...${NC}"
      rustup toolchain install "${RUST_TOOLCHAIN}" --profile minimal
      rustup default "${RUST_TOOLCHAIN}"
    else
      echo -e "${BLUE}[*] Installing Rust toolchain (${RUST_TOOLCHAIN}) & Cargo automatically via rustup...${NC}"
      curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain "${RUST_TOOLCHAIN}"
    fi
  else
    echo -e "${CYAN}[*] Found compatible Rust toolchain: $(rustc --version) / $(cargo --version)${NC}"
  fi

  if [ -x "${CARGO_HOME}/bin/cargo" ]; then
    ln -sf "${CARGO_HOME}/bin/cargo" /usr/local/bin/cargo
  fi
  if [ -x "${CARGO_HOME}/bin/rustc" ]; then
    ln -sf "${CARGO_HOME}/bin/rustc" /usr/local/bin/rustc
  fi
  if [ -x "${CARGO_HOME}/bin/rustup" ]; then
    ln -sf "${CARGO_HOME}/bin/rustup" /usr/local/bin/rustup
  fi
}

configure_shell_env() {
  echo -e "${CYAN}[*] Registering environment variables in /etc/profile.d/ferrous-panel.sh and shell profiles...${NC}"
  cat > /etc/profile.d/ferrous-panel.sh <<'EOF_PROFILE'
# Managed by FerrousPanel — System-wide Rust/Cargo & FerrousPanel environment variables
export RUSTUP_HOME="/root/.rustup"
export CARGO_HOME="/root/.cargo"
export FERROUS_ENV_FILE="/etc/ferrous-panel/panel.env"
export FERROUSX_ENV_FILE="/etc/ferrousx/ferrousx.env"

case ":${PATH}:" in
  *":/usr/local/bin:"*) ;;
  *) export PATH="/usr/local/bin:${PATH}" ;;
esac

if [ -d "/root/.cargo/bin" ]; then
  case ":${PATH}:" in
    *":/root/.cargo/bin:"*) ;;
    *) export PATH="/root/.cargo/bin:${PATH}" ;;
  esac
fi

if [ -r "/etc/ferrous-panel/panel.env" ]; then
  set -a
  # shellcheck disable=SC1091
  . /etc/ferrous-panel/panel.env
  set +a
fi

if [ -r "/etc/ferrousx/ferrousx.env" ]; then
  set -a
  # shellcheck disable=SC1091
  . /etc/ferrousx/ferrousx.env
  set +a
fi
EOF_PROFILE
  chmod 0644 /etc/profile.d/ferrous-panel.sh

  for rc_file in /root/.bashrc /root/.profile /etc/bash.bashrc; do
    if [ -f "$rc_file" ] && ! grep -q '/etc/profile.d/ferrous-panel.sh' "$rc_file" 2>/dev/null; then
      printf '\n# FerrousPanel & Cargo environment\n[ -f /etc/profile.d/ferrous-panel.sh ] && . /etc/profile.d/ferrous-panel.sh\n' >> "$rc_file"
    fi
  done
}

ensure_cargo_installed
configure_shell_env

# ==============================================================================
# [3/7] Prepare System Directories
# ==============================================================================
echo -e "${BLUE}[3/7] Preparing system directories (/var/lib/ferrous-panel, /www/wwwroot, /www/acme)...${NC}"
mkdir -p /etc/ferrous-panel "${DATA_DIR}" "${WWWROOT}" /www/acme "${BACKUPS_DIR}"
chmod 700 "${DATA_DIR}" /etc/ferrous-panel "${BACKUPS_DIR}"
chown -R www-data:www-data "${WWWROOT}" /www/acme 2>/dev/null || true

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

SHA256SUMS_FETCHED=false
if curl -fsSL --connect-timeout 10 -o "${TMP_DIR}/SHA256SUMS.txt" "${RELEASE_BASE}/SHA256SUMS.txt" 2>/dev/null; then
  SHA256SUMS_FETCHED=true
else
  rm -f "${TMP_DIR}/SHA256SUMS.txt"
fi

verify_sha256_entry() {
  local sums_file="$1"
  local asset_name="$2"
  local work_dir="$3"
  local label="$4"

  if [ ! -f "${sums_file}" ]; then
    if [ "${INSECURE_SKIP_VERIFY}" = true ]; then
      echo -e "${YELLOW}[WARNING] --insecure-skip-verify active: skipping missing SHA-256 manifest for ${label} (${asset_name}).${NC}" >&2
      return 0
    fi
    echo -e "${RED}[ERROR] Cannot download SHA-256 checksum manifest for ${label} (${asset_name}). Refusing unverified binary install.${NC}" >&2
    echo -e "${YELLOW}Pass --insecure-skip-verify ONLY if you explicitly accept installing an unverified binary.${NC}" >&2
    exit 1
  fi

  local matched_line
  matched_line="$(grep -E "[[:space:]](\./|\*)?${asset_name}$" "${sums_file}" | head -n 1 || true)"
  if [ -z "${matched_line}" ]; then
    if [ "${INSECURE_SKIP_VERIFY}" = true ]; then
      echo -e "${YELLOW}[WARNING] --insecure-skip-verify active: no SHA-256 entry found for ${asset_name} in ${label}.${NC}" >&2
      return 0
    fi
    echo -e "${RED}[ERROR] No SHA-256 entry matching '${asset_name}' in ${label} checksum manifest. Aborting installation.${NC}" >&2
    exit 1
  fi

  local expected_hash
  expected_hash="$(printf '%s\n' "${matched_line}" | awk '{print $1}')"
  if ! (cd "${work_dir}" && printf '%s  %s\n' "${expected_hash}" "${asset_name}" | sha256sum -c -); then
    echo -e "${RED}[ERROR] SHA-256 verification FAILED for ${asset_name} (${label}). Aborting installation.${NC}" >&2
    exit 1
  fi
}

download_release_binary() {
  local asset_name="$1"
  local dest_path="$2"
  local url="${RELEASE_BASE}/${asset_name}"
  local tmp_file="${TMP_DIR}/${asset_name}"

  if [ "${SHA256SUMS_FETCHED}" != true ] && [ "${INSECURE_SKIP_VERIFY}" != true ]; then
    echo -e "${RED}[ERROR] Failed to fetch ${RELEASE_BASE}/SHA256SUMS.txt; refusing unverified binary download (${asset_name}).${NC}" >&2
    echo -e "${YELLOW}Pass --insecure-skip-verify to bypass checksum verification.${NC}" >&2
    exit 1
  fi

  echo -e "${CYAN}[*] Downloading prebuilt binary ${url}...${NC}"
  curl -fsSL --retry 3 --connect-timeout 10 -o "$tmp_file" "$url"

  verify_sha256_entry "${TMP_DIR}/SHA256SUMS.txt" "${asset_name}" "${TMP_DIR}" "FerrousPanel release"

  install -m 0755 "$tmp_file" "$dest_path"
}

install_zero_node_js_css_toolchain() {
  local bun_arch="x64"
  local tw_arch="x64"
  if [ "${ARCH}" = "aarch64" ]; then
    bun_arch="aarch64"
    tw_arch="arm64"
  fi

  if [ ! -x /usr/local/bin/bun ]; then
    echo -e "${CYAN}[*] Installing Bun single native binary (Zero-Node.js JS/TS runtime & bundler)...${NC}"
    if ! command -v unzip >/dev/null 2>&1 && command -v apt-get >/dev/null 2>&1; then
      DEBIAN_FRONTEND=noninteractive apt-get install -y -qq unzip >/dev/null 2>&1 || true
    fi
    mkdir -p "${TMP_DIR}/bun-dl"
    local bun_asset="bun-linux-${bun_arch}.zip"
    if curl -fsSL --retry 3 --connect-timeout 15 -o "${TMP_DIR}/bun-dl/${bun_asset}" \
      "https://github.com/oven-sh/bun/releases/latest/download/${bun_asset}"; then
      curl -fsSL --connect-timeout 15 -o "${TMP_DIR}/bun-dl/SHASUMS256.txt" \
        "https://github.com/oven-sh/bun/releases/latest/download/SHASUMS256.txt" 2>/dev/null || rm -f "${TMP_DIR}/bun-dl/SHASUMS256.txt"
      verify_sha256_entry "${TMP_DIR}/bun-dl/SHASUMS256.txt" "${bun_asset}" "${TMP_DIR}/bun-dl" "Bun release"
      if unzip -qo "${TMP_DIR}/bun-dl/${bun_asset}" -d "${TMP_DIR}/bun-dl" \
        && [ -f "${TMP_DIR}/bun-dl/bun-linux-${bun_arch}/bun" ]; then
        install -m 0755 "${TMP_DIR}/bun-dl/bun-linux-${bun_arch}/bun" /usr/local/bin/bun
        echo -e "${GREEN}[+] Verified & installed Bun $(/usr/local/bin/bun --version 2>/dev/null || echo 'latest') -> /usr/local/bin/bun (Zero-Node.js).${NC}"
      else
        echo -e "${RED}[ERROR] Failed to unpack verified Bun archive.${NC}" >&2
        exit 1
      fi
    else
      echo -e "${YELLOW}[!] Could not download Bun binary right now (you can install later via Software Store).${NC}"
    fi
  fi
  if [ -x /usr/local/bin/bun ]; then
    local zn_dir="/usr/local/lib/ferrous-zero-node/bin"
    mkdir -p "${zn_dir}"
    chmod 0755 "${zn_dir}"
    ln -sf /usr/local/bin/bun "${zn_dir}/node"
    ln -sf /usr/local/bin/bun "${zn_dir}/bunx"
    cat > "${zn_dir}/npx" <<'EOF_ZN_NPX'
#!/bin/sh
exec /usr/local/bin/bun --bun x "$@"
EOF_ZN_NPX
    cat > "${zn_dir}/npm" <<'EOF_ZN_NPM'
#!/bin/sh
cmd="${1:-}"
case "$cmd" in
  -v|--version) echo "10.9.0-ferrous-zero-node"; exit 0 ;;
  ci) shift; exec /usr/local/bin/bun install --frozen-lockfile --no-progress ;;
  install|i|add)
    shift
    if [ $# -gt 0 ] && [ "${1#-}" = "$1" ]; then
      exec /usr/local/bin/bun add "$@"
    fi
    exec /usr/local/bin/bun install --no-progress
    ;;
  run) shift; exec /usr/local/bin/bun --bun run "$@" ;;
  start) shift; exec /usr/local/bin/bun --bun run start "$@" ;;
  test) shift; exec /usr/local/bin/bun --bun run test "$@" ;;
  exec) shift; exec /usr/local/bin/bun --bun x "$@" ;;
  *) exec /usr/local/bin/bun --bun "$@" ;;
esac
EOF_ZN_NPM
    cat > "${zn_dir}/pnpm" <<'EOF_ZN_PNPM'
#!/bin/sh
cmd="${1:-}"
case "$cmd" in
  -v|--version) echo "9.15.0-ferrous-zero-node"; exit 0 ;;
  ""|install|i) [ $# -gt 0 ] && shift; exec /usr/local/bin/bun install --no-progress ;;
  add) shift; exec /usr/local/bin/bun add "$@" ;;
  remove|rm|uninstall) shift; exec /usr/local/bin/bun remove "$@" ;;
  dlx|exec) shift; exec /usr/local/bin/bun --bun x "$@" ;;
  run) shift; exec /usr/local/bin/bun --bun run "$@" ;;
  *) exec /usr/local/bin/bun --bun run "$@" ;;
esac
EOF_ZN_PNPM
    cat > "${zn_dir}/yarn" <<'EOF_ZN_YARN'
#!/bin/sh
cmd="${1:-}"
case "$cmd" in
  -v|--version) echo "1.22.22-ferrous-zero-node"; exit 0 ;;
  ""|install) [ $# -gt 0 ] && shift; exec /usr/local/bin/bun install --no-progress ;;
  add) shift; exec /usr/local/bin/bun add "$@" ;;
  remove) shift; exec /usr/local/bin/bun remove "$@" ;;
  dlx|exec) shift; exec /usr/local/bin/bun --bun x "$@" ;;
  run) shift; exec /usr/local/bin/bun --bun run "$@" ;;
  *) exec /usr/local/bin/bun --bun run "$@" ;;
esac
EOF_ZN_YARN
    chmod 0755 "${zn_dir}/npx" "${zn_dir}/npm" "${zn_dir}/pnpm" "${zn_dir}/yarn"
    for _shim in node bunx npm npx pnpm yarn; do
      if ! command -v "${_shim}" >/dev/null 2>&1; then
        ln -sf "${zn_dir}/${_shim}" "/usr/local/bin/${_shim}"
      fi
    done
    echo -e "${GREEN}[+] Enabled Zero-Node.js app shims (node/npm/npx/pnpm/yarn/bunx -> bun) at ${zn_dir}.${NC}"
  fi

  if [ ! -x /usr/local/bin/tailwindcss ]; then
    echo -e "${CYAN}[*] Installing Tailwind CSS v4 standalone native CLI (Rust Oxide, Zero-Node.js)...${NC}"
    mkdir -p "${TMP_DIR}/tw-dl"
    local tw_asset="tailwindcss-linux-${tw_arch}"
    if curl -fsSL --retry 3 --connect-timeout 15 -o "${TMP_DIR}/tw-dl/${tw_asset}" \
      "https://github.com/tailwindlabs/tailwindcss/releases/latest/download/${tw_asset}"; then
      if ! curl -fsSL --connect-timeout 15 -o "${TMP_DIR}/tw-dl/sha256sums.txt" \
        "https://github.com/tailwindlabs/tailwindcss/releases/latest/download/sha256sums.txt" 2>/dev/null; then
        curl -fsSL --connect-timeout 15 -o "${TMP_DIR}/tw-dl/sha256sums.txt" \
          "https://github.com/tailwindlabs/tailwindcss/releases/latest/download/SHA256SUMS.txt" 2>/dev/null || rm -f "${TMP_DIR}/tw-dl/sha256sums.txt"
      fi
      verify_sha256_entry "${TMP_DIR}/tw-dl/sha256sums.txt" "${tw_asset}" "${TMP_DIR}/tw-dl" "Tailwind CSS release"
      install -m 0755 "${TMP_DIR}/tw-dl/${tw_asset}" /usr/local/bin/tailwindcss
      echo -e "${GREEN}[+] Verified & installed Tailwind CSS v4 standalone binary -> /usr/local/bin/tailwindcss (Zero-Node.js).${NC}"
    else
      echo -e "${YELLOW}[!] Could not download Tailwind CSS standalone binary right now (you can install later via Software Store).${NC}"
    fi
  fi

  if [ ! -x /usr/local/bin/wasmtime ] && command -v curl >/dev/null 2>&1 && command -v tar >/dev/null 2>&1; then
    local wt_arch="x86_64"
    [ "${ARCH}" = "aarch64" ] && wt_arch="aarch64"
    local wt_json wt_url wt_sha
    wt_json="$(curl -fsSL --connect-timeout 10 -H "Accept: application/vnd.github+json" "https://api.github.com/repos/bytecodealliance/wasmtime/releases/latest" 2>/dev/null || true)"
    wt_url="$(printf '%s\n' "$wt_json" | grep -oE "https://[^\"]+wasmtime-[^\"]+-${wt_arch}-linux\.tar\.xz" | head -n 1 || true)"
    if [ -n "$wt_url" ]; then
      wt_sha="$(printf '%s\n' "$wt_json" | grep -B8 -F "$wt_url" | sed -n 's/.*"digest"[[:space:]]*:[[:space:]]*"sha256:\([0-9a-fA-F]\{64\}\)".*/\1/p' | head -n 1 || true)"
      mkdir -p "${TMP_DIR}/wt-dl"
      if [ -z "$wt_sha" ] && curl -fsSL --connect-timeout 10 -o "${TMP_DIR}/wt-dl/wt.sha256" "${wt_url}.sha256" 2>/dev/null; then
        wt_sha="$(awk '{print $1}' "${TMP_DIR}/wt-dl/wt.sha256" | grep -E '^[0-9a-fA-F]{64}$' | head -n 1 || true)"
      fi
      if [ -z "$wt_sha" ] && [ "${INSECURE_SKIP_VERIFY}" != true ]; then
        echo -e "${YELLOW}[!] Skipping Wasmtime install: no SHA-256 digest available for ${wt_url} (pass --insecure-skip-verify to override).${NC}" >&2
      elif curl -fsSL --retry 2 --connect-timeout 15 -o "${TMP_DIR}/wt-dl/wt.tar.xz" "$wt_url"; then
        if [ -n "$wt_sha" ]; then
          if ! (cd "${TMP_DIR}/wt-dl" && printf '%s  wt.tar.xz\n' "$wt_sha" | sha256sum -c -); then
            echo -e "${RED}[ERROR] SHA-256 verification FAILED for Wasmtime (${wt_url}).${NC}" >&2
            exit 1
          fi
        else
          echo -e "${YELLOW}[WARNING] --insecure-skip-verify active: installing Wasmtime without SHA-256 check.${NC}" >&2
        fi
        echo -e "${CYAN}[*] Installing verified Bytecode Alliance Wasmtime WASI runtime...${NC}"
        if tar -xJf "${TMP_DIR}/wt-dl/wt.tar.xz" -C "${TMP_DIR}/wt-dl" 2>/dev/null; then
          local wt_bin
          wt_bin="$(find "${TMP_DIR}/wt-dl" -type f -name wasmtime | head -n 1 || true)"
          [ -n "$wt_bin" ] && install -m 0755 "$wt_bin" /usr/local/bin/wasmtime && echo -e "${GREEN}[+] Verified & installed Wasmtime -> /usr/local/bin/wasmtime.${NC}"
        fi
      fi
    fi
  fi
}

if [ "${INSTALL_JS_TOOLCHAIN}" = true ]; then
  install_zero_node_js_css_toolchain
fi

# ==============================================================================
# [4/7] Fetch Source & Build Pure-Rust FerrousPanel (Built-in Native UI)
# ==============================================================================
echo -e "${BLUE}[4/7] Building Pure-Rust FerrousPanel with Cargo (built-in Native UI, zero Node.js)...${NC}"

if [ "$PREBUILT_BINARY_ONLY" = true ]; then
  download_release_binary "ferrous-panel-linux-${ARCH}" "${BIN_PANEL}"
  if [ "$WEB_ENGINE" = "ferrousx" ]; then
    download_release_binary "ferrousx-bin-linux-${ARCH}" "${BIN_FERROUSX}"
    if download_release_binary "ferrousx-ctl-linux-${ARCH}" "${BIN_FERROUSX_CTL}" 2>/dev/null; then
      ln -sf "${BIN_FERROUSX_CTL}" /usr/local/bin/fx
    fi
  fi
else
  # Determine source workspace directory (current directory if inside repo, otherwise clone to /usr/local/src/ferrous-panel)
  BUILD_WORKSPACE=""
  if [ -f "./Cargo.toml" ] && [ -d "./crates/ferrous-panel" ]; then
    BUILD_WORKSPACE="$(pwd)"
    echo -e "${CYAN}[*] Using current repository workspace at ${BUILD_WORKSPACE}${NC}"
  else
    echo -e "${CYAN}[*] Syncing source repository (${REPO_SLUG}@${GIT_BRANCH}) to ${SRC_DIR}...${NC}"
    mkdir -p "$(dirname "${SRC_DIR}")"
    if [ -d "${SRC_DIR}/.git" ]; then
      git -C "${SRC_DIR}" fetch --depth 1 --force origin "${GIT_BRANCH}:refs/remotes/origin/${GIT_BRANCH}" || \
        git -C "${SRC_DIR}" fetch --depth 1 origin "${GIT_BRANCH}"
      git -C "${SRC_DIR}" reset --hard "origin/${GIT_BRANCH}" || \
        git -C "${SRC_DIR}" reset --hard FETCH_HEAD
    else
      rm -rf "${SRC_DIR}"
      git clone --depth 1 --branch "${GIT_BRANCH}" "https://github.com/${REPO_SLUG}.git" "${SRC_DIR}"
    fi
    BUILD_WORKSPACE="${SRC_DIR}"
  fi

  echo -e "${GREEN}[+] Pure-Rust Native Panel UI (crates/ferrous-panel/src/ui) compiles directly into the binary — zero Node.js/npm/Vite required.${NC}"

  INSTALL_PROFILE_ARGS="--release"
  INSTALL_TARGET_DIR="release"
  if grep -q '^\[profile\.vps\]' "${BUILD_WORKSPACE}/Cargo.toml" 2>/dev/null; then
    INSTALL_PROFILE_ARGS="--profile vps"
    INSTALL_TARGET_DIR="vps"
  fi
  echo -e "${CYAN}[*] Running: cargo build ${INSTALL_PROFILE_ARGS} -p ferrous-panel ...${NC}"
  (
    cd "${BUILD_WORKSPACE}"
    cargo build ${INSTALL_PROFILE_ARGS} -p ferrous-panel
  )

  install -m 0755 "${BUILD_WORKSPACE}/target/${INSTALL_TARGET_DIR}/ferrous-panel" "${BIN_PANEL}.new"
  mv -f "${BIN_PANEL}.new" "${BIN_PANEL}"
  if [ -d "${BUILD_WORKSPACE}/.git" ]; then
    mkdir -p "${DATA_DIR}"
    git -C "${BUILD_WORKSPACE}" rev-parse HEAD > "${DATA_DIR}/.installed-commit" 2>/dev/null || true
  fi

  if [ "$WEB_ENGINE" = "ferrousx" ]; then
    echo -e "${CYAN}[*] Syncing latest FerrousX from GitHub (${FERROUSX_REPO}@${FERROUSX_BRANCH}) into ${FERROUSX_SRC_DIR}...${NC}"
    FX_BUILT=false
    mkdir -p "$(dirname "${FERROUSX_SRC_DIR}")"
    if (
      if [ -d "${FERROUSX_SRC_DIR}/.git" ]; then
        (git -C "${FERROUSX_SRC_DIR}" fetch --depth 1 --force origin "${FERROUSX_BRANCH}:refs/remotes/origin/${FERROUSX_BRANCH}" || \
         git -C "${FERROUSX_SRC_DIR}" fetch --depth 1 origin "${FERROUSX_BRANCH}") &&
        (git -C "${FERROUSX_SRC_DIR}" reset --hard "origin/${FERROUSX_BRANCH}" || \
         git -C "${FERROUSX_SRC_DIR}" reset --hard FETCH_HEAD || \
         git -C "${FERROUSX_SRC_DIR}" reset --hard HEAD)
      else
        rm -rf "${FERROUSX_SRC_DIR}" &&
        git clone --depth 1 --branch "${FERROUSX_BRANCH}" "https://github.com/${FERROUSX_REPO}.git" "${FERROUSX_SRC_DIR}"
      fi
    ); then
      FX_COMMIT="$(git -C "${FERROUSX_SRC_DIR}" rev-parse --short HEAD 2>/dev/null || echo 'main')"
      if [ -f "${FERROUSX_SRC_DIR}/Cargo.toml" ] && grep -q '^rust-version = ' "${FERROUSX_SRC_DIR}/Cargo.toml"; then
        sed -i '/^rust-version = /d' "${FERROUSX_SRC_DIR}/Cargo.toml"
      fi
      if [ -f "${FERROUSX_SRC_DIR}/crates/ferrousx-core/Cargo.toml" ] && ! grep -Eq '^[[:space:]]*anyhow[[:space:]]*[.=]' "${FERROUSX_SRC_DIR}/crates/ferrousx-core/Cargo.toml"; then
        echo -e "${CYAN}[*] Applying compatibility patch: adding anyhow.workspace = true to upstream ferrousx-core/Cargo.toml...${NC}"
        awk '/^\[dependencies\]$/ { print; print "anyhow.workspace = true"; next } { print }' \
          "${FERROUSX_SRC_DIR}/crates/ferrousx-core/Cargo.toml" > "${FERROUSX_SRC_DIR}/crates/ferrousx-core/Cargo.toml.tmp" && \
          mv "${FERROUSX_SRC_DIR}/crates/ferrousx-core/Cargo.toml.tmp" "${FERROUSX_SRC_DIR}/crates/ferrousx-core/Cargo.toml"
      fi
      if [ -f "${FERROUSX_SRC_DIR}/crates/ferrousx-bin/Cargo.toml" ]; then
        for _dep in tokio-rustls toml; do
          if ! grep -Eq "^[[:space:]]*${_dep}[[:space:]]*[.=]" "${FERROUSX_SRC_DIR}/crates/ferrousx-bin/Cargo.toml"; then
            echo -e "${CYAN}[*] Applying compatibility patch: adding ${_dep}.workspace = true to upstream ferrousx-bin/Cargo.toml...${NC}"
            awk -v dep="${_dep}.workspace = true" '/^\[dependencies\]$/ { print; print dep; next } { print }' \
              "${FERROUSX_SRC_DIR}/crates/ferrousx-bin/Cargo.toml" > "${FERROUSX_SRC_DIR}/crates/ferrousx-bin/Cargo.toml.tmp" && \
              mv "${FERROUSX_SRC_DIR}/crates/ferrousx-bin/Cargo.toml.tmp" "${FERROUSX_SRC_DIR}/crates/ferrousx-bin/Cargo.toml"
          fi
        done
      fi
      if [ -f "${FERROUSX_SRC_DIR}/Cargo.toml" ] && grep -q 'h3-quinn = "0\.0\.7"' "${FERROUSX_SRC_DIR}/Cargo.toml" && grep -q 'quinn = { version = "0\.11\.6"' "${FERROUSX_SRC_DIR}/Cargo.toml"; then
        echo -e "${CYAN}[*] Applying compatibility patch: pinning quinn = 0.11.6 & quinn-proto = 0.11.9 for h3-quinn 0.0.7...${NC}"
        sed -i 's/quinn = { version = "0\.11\.6"/quinn = { version = "=0.11.6"/' "${FERROUSX_SRC_DIR}/Cargo.toml"
        git -C "${FERROUSX_SRC_DIR}" ls-files --error-unmatch Cargo.lock >/dev/null 2>&1 || rm -f "${FERROUSX_SRC_DIR}/Cargo.lock"
        (cd "${FERROUSX_SRC_DIR}" && cargo generate-lockfile && cargo update -p quinn-proto --precise 0.11.9) || true
      fi
      if [ -f "${FERROUSX_SRC_DIR}/crates/ferrousx-http/src/server.rs" ]; then
        if grep -q 'if is_panel_request(req, &norm_path, cfg)' "${FERROUSX_SRC_DIR}/crates/ferrousx-http/src/server.rs"; then
          echo -e "${CYAN}[*] Applying compatibility patch: keeping ports 80/443 dedicated to websites (Panel is served exclusively on :8443 / custom port)...${NC}"
          sed -i 's/if is_panel_request(req, \&norm_path, cfg)/if false \&\& is_panel_request(req, \&norm_path, cfg)/g' "${FERROUSX_SRC_DIR}/crates/ferrousx-http/src/server.rs"
        fi
        if grep -q 'if cfg\.enable_phpmyadmin_route && is_admin_or_panel_host(host_no_port, cfg)' "${FERROUSX_SRC_DIR}/crates/ferrousx-http/src/server.rs"; then
          sed -i 's/if cfg\.enable_phpmyadmin_route && is_admin_or_panel_host(host_no_port, cfg)/if cfg.enable_phpmyadmin_route/' "${FERROUSX_SRC_DIR}/crates/ferrousx-http/src/server.rs"
        fi
        grep -q '"/pgadmin"' "${FERROUSX_SRC_DIR}/crates/ferrousx-http/src/server.rs" || sed -i 's#norm_path == "/phpadmin" || norm_path == "/phpmyadmin"#norm_path == "/phpadmin" || norm_path == "/phpmyadmin" || norm_path == "/pgadmin"#; s#norm_path.starts_with("/phpadmin/") || norm_path.starts_with("/phpmyadmin/")#norm_path.starts_with("/phpadmin/") || norm_path.starts_with("/phpmyadmin/") || norm_path.starts_with("/pgadmin/")#' "${FERROUSX_SRC_DIR}/crates/ferrousx-http/src/server.rs"
        grep -q '"/FPDatabase"' "${FERROUSX_SRC_DIR}/crates/ferrousx-http/src/server.rs" || sed -i 's#norm_path == "/phpadmin"#norm_path == "/FPDatabase" || norm_path == "/fpdatabase" || norm_path == "/phpadmin"#; s#norm_path.starts_with("/phpadmin/")#norm_path.starts_with("/FPDatabase/") || norm_path.starts_with("/fpdatabase/") || norm_path.starts_with("/phpadmin/")#' "${FERROUSX_SRC_DIR}/crates/ferrousx-http/src/server.rs"
        if grep -q 'mut stream: up_stream,' "${FERROUSX_SRC_DIR}/crates/ferrousx-http/src/server.rs"; then
          echo -e "${CYAN}[*] Applying compatibility patch: fixing struct pattern mutability in upstream ferrousx-http/src/server.rs...${NC}"
          sed -i 's/mut stream: up_stream,/stream: mut up_stream,/g' "${FERROUSX_SRC_DIR}/crates/ferrousx-http/src/server.rs"
        fi
        if grep -q 'while let Some(chunk) = match decoder\.next_decoded()' "${FERROUSX_SRC_DIR}/crates/ferrousx-http/src/server.rs"; then
          echo -e "${CYAN}[*] Applying compatibility patch: fixing chunked decoder loop in upstream ferrousx-http/src/server.rs...${NC}"
          awk '
            /while let Some\(chunk\) = match decoder\.next_decoded\(\) \{/ {
              print "                    let mut stream_err = false;"
              print "                    loop {"
              print "                        match decoder.next_decoded() {"
              print "                            Ok(Some(chunk)) => {"
              print "                                write_http1_stream_chunk(stream, &chunk, use_chunked, stats).await?;"
              print "                            }"
              print "                            Ok(None) => break,"
              print "                            Err(_) => {"
              print "                                stream_err = true;"
              print "                                break;"
              print "                            }"
              print "                        }"
              print "                    }"
              print "                    if stream_err || decoder.is_done() {"
              print "                        break;"
              print "                    }"
              skip = 8
              next
            }
            skip > 0 { skip--; next }
            { print }
          ' "${FERROUSX_SRC_DIR}/crates/ferrousx-http/src/server.rs" > "${FERROUSX_SRC_DIR}/crates/ferrousx-http/src/server.rs.tmp" && \
            mv "${FERROUSX_SRC_DIR}/crates/ferrousx-http/src/server.rs.tmp" "${FERROUSX_SRC_DIR}/crates/ferrousx-http/src/server.rs"
        fi
        if grep -q 'let payload = serde_json::json!({' "${FERROUSX_SRC_DIR}/crates/ferrousx-http/src/server.rs" && ! grep -q '/www/server/default/index.html' "${FERROUSX_SRC_DIR}/crates/ferrousx-http/src/server.rs"; then
          awk '/let payload = serde_json::json!\(\{/ { print "if req.method == \"GET\" || req.method == \"HEAD\" { for cand in [\"/www/server/default/index.html\", \"/www/wwwroot/index.html\"] { if let Ok(tpl) = tokio::fs::read_to_string(cand).await { let sh = host_no_port.replace(\x27&\x27, \"&amp;\").replace(\x27<\x27, \"&lt;\").replace(\x27>\x27, \"&gt;\").replace(\x27\"\x27, \"&quot;\"); let html = tpl.replace(\"{{HOST}}\", &sh); return DispatchResponse::Buffered(HttpResponsePayload { status: if norm_path == \"/\" || norm_path == \"/index.html\" { StatusCode::OK } else { StatusCode::NOT_FOUND }, headers: vec![(\"Content-Type\".to_string(), \"text/html; charset=utf-8\".to_string()), (\"Cache-Control\".to_string(), \"no-store\".to_string())], body: if req.method == \"HEAD\" { Bytes::new() } else { Bytes::from(html) } }); } } }" } { print }' "${FERROUSX_SRC_DIR}/crates/ferrousx-http/src/server.rs" > "${FERROUSX_SRC_DIR}/crates/ferrousx-http/src/server.rs.tmp" && \
            mv "${FERROUSX_SRC_DIR}/crates/ferrousx-http/src/server.rs.tmp" "${FERROUSX_SRC_DIR}/crates/ferrousx-http/src/server.rs"
        fi
      fi
      if [ -f "${FERROUSX_SRC_DIR}/crates/ferrousx-proxy/src/fastcgi.rs" ] && grep -q 'let mut saw_end_request = false;' "${FERROUSX_SRC_DIR}/crates/ferrousx-proxy/src/fastcgi.rs"; then
        sed -i 's/let mut saw_end_request = false;/let saw_end_request: bool;/' "${FERROUSX_SRC_DIR}/crates/ferrousx-proxy/src/fastcgi.rs"
      fi
      if [ -f "${FERROUSX_SRC_DIR}/crates/ferrousx-bin/src/cli.rs" ] && grep -q 'http://<Server-IP>/phpadmin/' "${FERROUSX_SRC_DIR}/crates/ferrousx-bin/src/cli.rs"; then
        echo -e "${CYAN}[*] Applying compatibility patch: auto-detecting VPS IP/domain for phpMyAdmin in upstream ferrousx-bin/src/cli.rs...${NC}"
        awk '
          /^fn print_admin_overview\(socket: &Path\) \{/ {
            print "fn resolve_vps_public_host(file_env: &std::collections::HashMap<String, String>) -> String {"
            print "    if let Some(domain) = resolve_env_var(\"FERROUS_CUSTOM_DOMAIN\", file_env) {"
            print "        let d = domain.trim();"
            print "        if !d.is_empty() && d != \"127.0.0.1\" && d != \"localhost\" {"
            print "            return d.to_string();"
            print "        }"
            print "    }"
            print "    if let Ok(panel_env) = std::fs::read_to_string(\"/etc/ferrous-panel/panel.env\") {"
            print "        for line in panel_env.lines() {"
            print "            if let Some(v) = line.trim().strip_prefix(\"FERROUS_CUSTOM_DOMAIN=\") {"
            print "                let d = v.trim().trim_matches(|c: char| c as u32 == 34 || c as u32 == 39);"
            print "                if !d.is_empty() && d != \"127.0.0.1\" && d != \"localhost\" {"
            print "                    return d.to_string();"
            print "                }"
            print "            }"
            print "        }"
            print "    }"
            print "    if let Some(ip) = resolve_env_var(\"FERROUSX_SERVER_IP\", file_env) {"
            print "        let s = ip.trim();"
            print "        if !s.is_empty() && s != \"127.0.0.1\" && s != \"localhost\" {"
            print "            return s.to_string();"
            print "        }"
            print "    }"
            print "    if let Ok(out) = Command::new(\"hostname\").arg(\"-I\").output() {"
            print "        if out.status.success() {"
            print "            let stdout = String::from_utf8_lossy(&out.stdout);"
            print "            for tok in stdout.split_whitespace() {"
            print "                if tok.contains(\".\") && !tok.starts_with(\"127.\") {"
            print "                    return tok.to_string();"
            print "                }"
            print "            }"
            print "        }"
            print "    }"
            print "    \"127.0.0.1\".to_string()"
            print "}"
            print ""
            print
            next
          }
          /phpMyAdmin Proxy  : http:\/\/<Server-IP>\/phpadmin\// {
            print "    let vps_host = resolve_vps_public_host(&file_env);"
            print "    println!(\" • FPSql & Database  : http://{vps_host}/FPDatabase/ (backend 127.0.0.1:888)\");"
            next
          }
          /Khởi động lại phpMyAdmin nội bộ \(127\.0\.0\.1:888\)/ {
            print "        let pma_host = resolve_vps_public_host(&load_default_env_map());"
            print "        let pma_label = format!(\"Khởi động lại FPSql & Database ({pma_host}/FPDatabase/)\");"
            print "        println!(\"\\x1b[1;36m║\\x1b[0m  \\x1b[1;33m[5]\\x1b[0m {:<61} \\x1b[1;36m║\\x1b[0m\", pma_label);"
            next
          }
          /Đã khởi động lại ferrous-pma\.service \(127\.0\.0\.1:888\)!/ {
            print "                        \"\\x1b[1;32m✓ Đã khởi động lại ferrous-pma.service -> http://{}/FPDatabase/\\x1b[0m\","
            print "                        resolve_vps_public_host(&load_default_env_map())"
            next
          }
          { print }
        ' "${FERROUSX_SRC_DIR}/crates/ferrousx-bin/src/cli.rs" > "${FERROUSX_SRC_DIR}/crates/ferrousx-bin/src/cli.rs.tmp" && \
          mv "${FERROUSX_SRC_DIR}/crates/ferrousx-bin/src/cli.rs.tmp" "${FERROUSX_SRC_DIR}/crates/ferrousx-bin/src/cli.rs"
      fi
      if [ -f "${FERROUSX_SRC_DIR}/crates/ferrousx-bin/src/main.rs" ]; then
        if grep -q 'let certified = load_certified_key(cert_path, key_path)?;' "${FERROUSX_SRC_DIR}/crates/ferrousx-bin/src/main.rs"; then
          sed -i 's/let certified = load_certified_key(cert_path, key_path)?;/let Ok(certified) = load_certified_key(cert_path, key_path) else { warn!(domain = %vhost.server_name, "Skipping unreadable TLS certificate for vhost"); continue; };/' "${FERROUSX_SRC_DIR}/crates/ferrousx-bin/src/main.rs"
        fi
      fi
      for _cfg_rs in "${FERROUSX_SRC_DIR}/crates/ferrousx-config/src/config.rs" "${FERROUSX_SRC_DIR}/crates/ferrousx-core/src/config.rs"; do
        if [ -f "${_cfg_rs}" ] && grep -q 'validate_pem_cert_and_key_files(&clean_cert, &clean_key)?;' "${_cfg_rs}"; then
          awk '
            /validate_pem_cert_and_key_files\(&clean_cert, &clean_key\)\?;/ {
              if ((getline next_line) > 0 && next_line ~ /\(Some\(clean_cert\), Some\(clean_key\)\)/) {
                print "            if clean_cert.is_file() && clean_key.is_file() {"
                print "                validate_pem_cert_and_key_files(&clean_cert, &clean_key)?;"
                print "                (Some(clean_cert), Some(clean_key))"
                print "            } else {"
                print "                eprintln!(\"[WARNING] SSL certificate missing for {}: {} — downgrading site to HTTP-only\", source_file.display(), clean_cert.display());"
                print "                (None, None)"
                print "            }"
                next
              } else {
                print "            if clean_cert.is_file() && clean_key.is_file() { validate_pem_cert_and_key_files(&clean_cert, &clean_key)?; } else { eprintln!(\"[WARNING] SSL certificate missing for {}: {} — downgrading site to HTTP-only\", source_file.display(), clean_cert.display()); }"
                if (next_line != "") print next_line
                next
              }
            }
            /ssl_enabled:[[:space:]]*raw\.ssl\.enabled,/ {
              print "            ssl_enabled: raw.ssl.enabled && ssl_cert_path.is_some() && ssl_key_path.is_some(),"
              next
            }
            /redirect_https:[[:space:]]*raw\.ssl\.redirect_https,/ {
              print "            redirect_https: raw.ssl.redirect_https && ssl_cert_path.is_some() && ssl_key_path.is_some(),"
              next
            }
            { print }
          ' "${_cfg_rs}" > "${_cfg_rs}.tmp" && mv "${_cfg_rs}.tmp" "${_cfg_rs}"
        fi
      done
      echo -e "${CYAN}[*] Building upstream FerrousX (${FX_COMMIT}) binaries (ferrousx-bin + ferrousx-ctl)...${NC}"
      if (cd "${FERROUSX_SRC_DIR}" && cargo build --release --bin ferrousx-bin --bin ferrousx-ctl); then
        if [ -x "${FERROUSX_SRC_DIR}/target/release/ferrousx-bin" ]; then
          install -m 0755 "${FERROUSX_SRC_DIR}/target/release/ferrousx-bin" "${BIN_FERROUSX}"
          FX_BUILT=true
        fi
        if [ -x "${FERROUSX_SRC_DIR}/target/release/ferrousx-ctl" ]; then
          install -m 0755 "${FERROUSX_SRC_DIR}/target/release/ferrousx-ctl" "${BIN_FERROUSX_CTL}"
          ln -sf "${BIN_FERROUSX_CTL}" /usr/local/bin/fx
        fi
      fi
    fi

    if [ "$FX_BUILT" = false ]; then
      echo -e "${YELLOW}[!] Falling back to embedded workspace FerrousX crate (-p ferrousx)...${NC}"
      (
        cd "${BUILD_WORKSPACE}"
        cargo build --release -p ferrousx
      )
      if [ -x "${BUILD_WORKSPACE}/target/release/ferrousx-bin" ]; then
        install -m 0755 "${BUILD_WORKSPACE}/target/release/ferrousx-bin" "${BIN_FERROUSX}"
      fi
      if [ -x "${BUILD_WORKSPACE}/target/release/ferrousx-ctl" ]; then
        install -m 0755 "${BUILD_WORKSPACE}/target/release/ferrousx-ctl" "${BIN_FERROUSX_CTL}"
        ln -sf "${BIN_FERROUSX_CTL}" /usr/local/bin/fx
      fi
    fi
  fi
fi

ln -sf "${BIN_PANEL}" /usr/local/bin/fp
ln -sf "${BIN_PANEL}" /usr/local/bin/ferrous

# ==============================================================================
# [5/7] Configure Active Web Server Engine (Nginx or FerrousX) & phpMyAdmin Proxy
# ==============================================================================
ensure_default_landing_page() {
  mkdir -p /www/server/default /www/wwwroot
  chmod 0755 /www /www/server /www/server/default /www/wwwroot 2>/dev/null || true
  if [ -f "${SRC_DIR}/crates/ferrous-panel/src/modules/default_pages.rs" ]; then
    awk '/^const UNCONFIGURED_HOST_HTML:/{f=1;next} f&&/^"##;$/{exit} f{print}' "${SRC_DIR}/crates/ferrous-panel/src/modules/default_pages.rs" > /www/server/default/index.html.tmp 2>/dev/null || true
    if [ -s /www/server/default/index.html.tmp ] && grep -q 'FerrousPanel-Managed-Default-Index' /www/server/default/index.html.tmp 2>/dev/null; then
      chmod 0644 /www/server/default/index.html.tmp && mv -f /www/server/default/index.html.tmp /www/server/default/index.html
    else
      rm -f /www/server/default/index.html.tmp
    fi
  fi
  if [ ! -f /www/server/default/index.html ]; then
    printf '<!DOCTYPE html><!-- FerrousPanel-Managed-Default-Index --><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Ferrous Edge Node</title><style>body{margin:0;min-height:100vh;display:grid;place-items:center;background:#060913;color:#f8fafc;font-family:system-ui,sans-serif}.c{max-width:560px;padding:28px;border-radius:16px;background:#0f172a;border:1px solid #334155}code{color:#fb923c}</style></head><body><main class="c"><h2>Ferrous Edge Server Ready</h2><p><code>{{HOST}}</code> is online. Add this domain in <b>FerrousPanel → Websites &amp; Apps</b> to deploy your site.</p></main></body></html>\n' > /www/server/default/index.html
    chmod 0644 /www/server/default/index.html 2>/dev/null || true
  fi
  if [ ! -f /www/wwwroot/index.html ] || grep -qE 'Welcome to nginx|FerrousPanel-Managed-Default-Index' /www/wwwroot/index.html 2>/dev/null; then
    cp -f /www/server/default/index.html /www/wwwroot/index.html 2>/dev/null || true
    chmod 0644 /www/wwwroot/index.html 2>/dev/null || true
  fi
}

setup_phpmyadmin_proxy() {
  ensure_default_landing_page
  if systemctl is-active --quiet ferrous-pma.service 2>/dev/null || systemctl is-enabled --quiet ferrous-pma.service 2>/dev/null; then
    systemctl disable --now ferrous-pma.service 2>/dev/null || true
  fi
  rm -f /etc/systemd/system/ferrous-pma.service /etc/ferrousx/pma-router.php 2>/dev/null || true

  local pma_dir="/www/server/phpmyadmin"
  local pma_router="/www/server/ferrous-pma-router.php"
  local pma_tmp="/var/lib/phpmyadmin/tmp"
  local pma_port="18889"
  mkdir -p /www/server "${pma_tmp}"
  chmod 0755 /www /www/server /var/lib/phpmyadmin 2>/dev/null || true
  chmod 0770 "${pma_tmp}" 2>/dev/null || true

  local php_bin=""
  local php_ver=""
  for cand in /usr/bin/php8.3 /usr/bin/php8.2 /usr/bin/php8.1 /usr/bin/php8.4 /usr/bin/php /usr/bin/php7.4; do
    if [ -x "$cand" ]; then
      php_bin="$cand"
      case "$cand" in
        /usr/bin/php[0-9].[0-9]) php_ver="${cand#/usr/bin/php}" ;;
      esac
      break
    fi
  done
  if { [ -z "$php_bin" ] || ! "$php_bin" -m 2>/dev/null | grep -qi '^mysqli$' || ! "$php_bin" -m 2>/dev/null | grep -qi '^mbstring$' || ! "$php_bin" -m 2>/dev/null | grep -qi '^xml$'; } && command -v apt-get >/dev/null 2>&1; then
    DEBIAN_FRONTEND=noninteractive apt-get update -qq >/dev/null 2>&1 || true
    if [ -n "$php_ver" ]; then
      DEBIAN_FRONTEND=noninteractive apt-get install -y -qq -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold \
        "php${php_ver}-cli" "php${php_ver}-mysql" "php${php_ver}-mbstring" "php${php_ver}-xml" "php${php_ver}-zip" "php${php_ver}-curl" "php${php_ver}-gd" "php${php_ver}-intl" "php${php_ver}-bz2" >/dev/null 2>&1 || true
    fi
    DEBIAN_FRONTEND=noninteractive apt-get install -y -qq -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold \
      php-cli php-mysql php-mbstring php-xml php-zip php-curl php-gd php-intl php-bz2 >/dev/null 2>&1 || true
    for cand in /usr/bin/php8.3 /usr/bin/php8.2 /usr/bin/php8.1 /usr/bin/php8.4 /usr/bin/php /usr/bin/php7.4; do
      if [ -x "$cand" ]; then php_bin="$cand"; break; fi
    done
  fi

  if [ ! -f "${pma_dir}/index.php" ]; then
    echo -e "${CYAN}[*] Downloading Myphpadmin 5.2.3 from files.phpmyadmin.net...${NC}"
    mkdir -p "${pma_dir}"
    local pma_tar="/tmp/phpMyAdmin-official-$$.tar.gz"
    if curl -fsSL --retry 2 --connect-timeout 15 -o "${pma_tar}" "https://files.phpmyadmin.net/phpMyAdmin/5.2.3/phpMyAdmin-5.2.3-all-languages.tar.gz" \
      || curl -fsSL --retry 2 --connect-timeout 15 -o "${pma_tar}" "https://files.phpmyadmin.net/phpMyAdmin/5.2.2/phpMyAdmin-5.2.2-all-languages.tar.gz" \
      || curl -fsSL --retry 2 --connect-timeout 15 -o "${pma_tar}" "https://files.phpmyadmin.net/phpMyAdmin/5.2.1/phpMyAdmin-5.2.1-all-languages.tar.gz"; then
      tar -xzf "${pma_tar}" --strip-components=1 -C "${pma_dir}" || true
      rm -f "${pma_tar}"
    fi
  fi

  if [ -f "${pma_dir}/index.php" ] && [ -n "$php_bin" ]; then
    local sso_file="/etc/ferrous-panel/myphpadmin.sso.key"
    local legacy_sso_file="/var/lib/phpmyadmin/myphpadmin.sso.key"
    local worker_env_file="/etc/ferrous-panel/pma-worker.env"
    id -u ferrous-pma >/dev/null 2>&1 || useradd --system --home-dir /var/lib/ferrous-pma --shell /usr/sbin/nologin --no-create-home ferrous-pma 2>/dev/null || true
    mkdir -p /etc/ferrous-panel /var/lib/ferrous-pma "${pma_tmp}"
    chmod 0700 /etc/ferrous-panel 2>/dev/null || true
    chown root:ferrous-pma /var/lib/ferrous-pma 2>/dev/null || true
    chmod 0750 /var/lib/ferrous-pma 2>/dev/null || true
    if [ ! -s "${sso_file}" ]; then
      if [ -s "${legacy_sso_file}" ]; then
        cp -f "${legacy_sso_file}" "${sso_file}"
      else
        local gen_sso
        gen_sso="$(openssl rand -hex 24 2>/dev/null || true)"
        if [ -z "${gen_sso}" ]; then
          echo -e "${RED}[ERROR] openssl failed to generate CSPRNG myphpadmin SSO secret.${NC}" >&2
          return 1
        fi
        (umask 077 && printf '%s\n' "${gen_sso}" > "${sso_file}")
      fi
    fi
    rm -f "${legacy_sso_file}" 2>/dev/null || true
    chown root:root "${sso_file}" 2>/dev/null || true
    chmod 0600 "${sso_file}" 2>/dev/null || true

    local proxy_token=""
    if [ -f "${worker_env_file}" ]; then
      proxy_token="$(awk -F= '/^FERROUS_PMA_PROXY_TOKEN=/{print $2; exit}' "${worker_env_file}" | tr -d '[:space:]' || true)"
    fi
    if [ -z "${proxy_token}" ]; then
      proxy_token="$(openssl rand -hex 32 2>/dev/null || true)"
      if [ -z "${proxy_token}" ]; then
        echo -e "${RED}[ERROR] openssl failed to generate CSPRNG PMA proxy token.${NC}" >&2
        return 1
      fi
      (umask 077 && printf 'FERROUS_PMA_PROXY_TOKEN=%s\n' "${proxy_token}" > "${worker_env_file}")
    fi
    chown root:ferrous-pma "${worker_env_file}" 2>/dev/null || true
    chmod 0640 "${worker_env_file}" 2>/dev/null || true

    local sso_pw
    sso_pw="$(tr -d '[:space:]' < "${sso_file}" 2>/dev/null || true)"
    if [ -n "${sso_pw}" ] && command -v mysql >/dev/null 2>&1; then
      mysql --batch --raw <<EOF_PMA_SSO >/dev/null 2>&1 || true
CREATE DATABASE IF NOT EXISTS phpmyadmin CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;
CREATE USER IF NOT EXISTS 'fp_myphpadmin'@'localhost' IDENTIFIED BY '${sso_pw}';
CREATE USER IF NOT EXISTS 'fp_myphpadmin'@'127.0.0.1' IDENTIFIED BY '${sso_pw}';
ALTER USER 'fp_myphpadmin'@'localhost' IDENTIFIED BY '${sso_pw}';
ALTER USER 'fp_myphpadmin'@'127.0.0.1' IDENTIFIED BY '${sso_pw}';
GRANT ALL PRIVILEGES ON *.* TO 'fp_myphpadmin'@'localhost';
GRANT ALL PRIVILEGES ON *.* TO 'fp_myphpadmin'@'127.0.0.1';
REVOKE GRANT OPTION ON *.* FROM 'fp_myphpadmin'@'localhost';
REVOKE GRANT OPTION ON *.* FROM 'fp_myphpadmin'@'127.0.0.1';
FLUSH PRIVILEGES;
EOF_PMA_SSO
      if [ -f "${pma_dir}/sql/create_tables.sql" ]; then
        mysql phpmyadmin < "${pma_dir}/sql/create_tables.sql" >/dev/null 2>&1 || true
      fi
    fi

    if [ ! -f "${pma_dir}/config.inc.php" ] || ! grep -q "PmaNoRelation_DisableWarning" "${pma_dir}/config.inc.php" 2>/dev/null || ! grep -q "FERROUS_PMA_PROXY_TOKEN" "${pma_dir}/config.inc.php" 2>/dev/null; then
      local bf_secret
      bf_secret="$(openssl rand -hex 16 2>/dev/null || true)"
      if [ -z "${bf_secret}" ]; then
        echo -e "${RED}[ERROR] openssl failed to generate CSPRNG phpMyAdmin blowfish_secret.${NC}" >&2
        return 1
      fi
      cat > "${pma_dir}/config.inc.php" <<EOF_PMA_CFG
<?php
declare(strict_types=1);
\$cfg['blowfish_secret'] = '${bf_secret}';
\$ferrousExpectedProxyToken = trim((string) (getenv('FERROUS_PMA_PROXY_TOKEN') ?: ''));
\$ferrousProvidedProxyToken = trim((string) (\$_SERVER['HTTP_X_FERROUS_PMA_PROXY_TOKEN'] ?? ''));
\$ferrousTrustedProxy = ((\$_SERVER['REMOTE_ADDR'] ?? '') === '127.0.0.1')
    && \$ferrousExpectedProxyToken !== ''
    && \$ferrousProvidedProxyToken !== ''
    && hash_equals(\$ferrousExpectedProxyToken, \$ferrousProvidedProxyToken);
\$ferrousSsoActive = \$ferrousTrustedProxy
    && !empty(\$_SERVER['HTTP_X_FERROUS_PMA_AUTH'])
    && \$_SERVER['HTTP_X_FERROUS_PMA_AUTH'] === '1';
\$ferrousSsoPass = '';
if (\$ferrousSsoActive && !empty(\$_SERVER['HTTP_X_FERROUS_PMA_PASS'])) {
    \$ferrousSsoPass = trim((string) \$_SERVER['HTTP_X_FERROUS_PMA_PASS']);
}
for (\$i = 1; \$i <= 2; \$i++) {
    \$cfg['Servers'][\$i]['verbose'] = \$i === 1 ? 'FPSql & Database — MariaDB / MySQL (Socket)' : '127.0.0.1:3306 (TCP)';
    if (\$ferrousSsoPass !== '') {
        \$cfg['Servers'][\$i]['auth_type'] = 'config';
        \$cfg['Servers'][\$i]['user'] = 'fp_myphpadmin';
        \$cfg['Servers'][\$i]['password'] = \$ferrousSsoPass;
        \$cfg['Servers'][\$i]['controluser'] = 'fp_myphpadmin';
        \$cfg['Servers'][\$i]['controlpass'] = \$ferrousSsoPass;
    } else {
        \$cfg['Servers'][\$i]['auth_type'] = 'cookie';
    }
    \$cfg['Servers'][\$i]['host'] = \$i === 1 ? 'localhost' : '127.0.0.1';
    if (\$i === 2) {
        \$cfg['Servers'][\$i]['port'] = '3306';
    } elseif (file_exists('/run/mysqld/mysqld.sock')) {
        \$cfg['Servers'][\$i]['socket'] = '/run/mysqld/mysqld.sock';
    }
    \$cfg['Servers'][\$i]['compress'] = false;
    \$cfg['Servers'][\$i]['AllowNoPassword'] = false;
    \$cfg['Servers'][\$i]['pmadb'] = 'phpmyadmin';
    \$cfg['Servers'][\$i]['bookmarktable'] = 'pma__bookmark';
    foreach (['relation','table_info','table_coords','pdf_pages','column_info','history','table_uiprefs','tracking','userconfig','recent','favorite','users','usergroups','navigationhiding','savedsearches','central_columns','designer_settings','export_templates'] as \$t) {
        \$cfg['Servers'][\$i][\$t] = 'pma__' . \$t;
    }
}
\$cfg['PmaNoRelation_DisableWarning'] = true;
\$cfg['ZeroConf'] = true;
\$cfg['VersionCheck'] = false;
\$cfg['TempDir'] = '${pma_tmp}';
\$cfg['AllowThirdPartyFraming'] = 'sameorigin';
\$cfg['ExecTimeLimit'] = 300;
\$cfg['SendErrorReports'] = 'never';
EOF_PMA_CFG
      chown root:ferrous-pma "${pma_dir}/config.inc.php" 2>/dev/null || true
      chmod 0640 "${pma_dir}/config.inc.php"
    fi

    cat > "${pma_router}" <<'EOF_PMA_ROUTER'
<?php
$expectedProxyToken = trim((string) (getenv('FERROUS_PMA_PROXY_TOKEN') ?: ''));
$providedProxyToken = trim((string) ($_SERVER['HTTP_X_FERROUS_PMA_PROXY_TOKEN'] ?? ''));
if (($_SERVER['REMOTE_ADDR'] ?? '') !== '127.0.0.1'
    || $expectedProxyToken === ''
    || $providedProxyToken === ''
    || !hash_equals($expectedProxyToken, $providedProxyToken)) {
    http_response_code(403);
    echo 'Forbidden: untrusted internal proxy request';
    exit;
}
if (!empty($_SERVER['HTTP_X_FORWARDED_HOST']) && preg_match('/^[A-Za-z0-9._:-]{1,255}$/', (string) $_SERVER['HTTP_X_FORWARDED_HOST'])) {
    $_SERVER['HTTP_HOST'] = $_SERVER['HTTP_X_FORWARDED_HOST'];
}
if (!empty($_SERVER['HTTP_X_FORWARDED_PROTO']) && strtolower((string) $_SERVER['HTTP_X_FORWARDED_PROTO']) === 'https') {
    $_SERVER['HTTPS'] = 'on';
    $_SERVER['SERVER_PORT'] = '443';
}
if (!empty($_SERVER['HTTP_HOST']) && strpos($_SERVER['HTTP_HOST'], ':') !== false) {
    [$hName, $hPort] = explode(':', $_SERVER['HTTP_HOST'], 2);
    if ($hName !== '') $_SERVER['SERVER_NAME'] = $hName;
    if (ctype_digit($hPort)) $_SERVER['SERVER_PORT'] = $hPort;
}
$uri = parse_url($_SERVER['REQUEST_URI'] ?? '/', PHP_URL_PATH) ?: '/';
if ($uri === '/phpmyadmin') {
    header('Location: /phpmyadmin/', true, 302);
    exit;
}
if (strpos($uri, '/phpmyadmin/') !== 0) {
    http_response_code(403);
    echo 'Forbidden';
    exit;
}
$rel = substr($uri, strlen('/phpmyadmin'));
if ($rel === '' || $rel === '/') {
    $rel = '/index.php';
}
$blockedPrefixes = ['/setup', '/libraries', '/templates', '/vendor', '/sql', '/locale', '/.git', '/test'];
$blockedFiles = ['/config.inc.php', '/config.sample.inc.php', '/composer.json', '/composer.lock', '/package.json', '/yarn.lock'];
$relLower = strtolower($rel);
foreach ($blockedPrefixes as $pfx) {
    if ($relLower === $pfx || strpos($relLower, $pfx . '/') === 0) {
        http_response_code(403);
        echo 'Forbidden';
        exit;
    }
}
if (in_array($relLower, $blockedFiles, true)) {
    http_response_code(403);
    echo 'Forbidden';
    exit;
}
$base = realpath('/www/server/phpmyadmin');
if ($base === false) {
    http_response_code(503);
    echo 'Myphpadmin directory missing';
    exit;
}
$candidate = $base . $rel;
$real = realpath($candidate);
if ($real === false || strpos($real, $base) !== 0) {
    http_response_code(404);
    echo 'Not Found';
    exit;
}
if (is_dir($real)) {
    $idx = $real . '/index.php';
    if (is_file($idx)) {
        $real = $idx;
        $rel = rtrim($rel, '/') . '/index.php';
    } else {
        http_response_code(403);
        echo 'Forbidden';
        exit;
    }
}
$ext = strtolower(pathinfo($real, PATHINFO_EXTENSION));
if ($ext !== 'php') {
    return false;
}
chdir(dirname($real));
$_SERVER['SCRIPT_FILENAME'] = $real;
$_SERVER['SCRIPT_NAME'] = '/phpmyadmin' . $rel;
$_SERVER['PHP_SELF'] = '/phpmyadmin' . $rel;
require $real;
EOF_PMA_ROUTER
    chown root:ferrous-pma "${pma_router}" 2>/dev/null || true
    chmod 0640 "${pma_router}"
    chown -R root:ferrous-pma "${pma_dir}" 2>/dev/null || true
    chmod 0750 "${pma_dir}" 2>/dev/null || true
    chown -R ferrous-pma:ferrous-pma "${pma_tmp}" 2>/dev/null || true
    chmod 0750 "${pma_tmp}" 2>/dev/null || true

    cat > /etc/systemd/system/ferrous-phpmyadmin.service <<EOF_PMA_UNIT
[Unit]
Description=FerrousPanel Myphpadmin Worker (127.0.0.1:${pma_port})
After=network.target mariadb.service mysql.service

[Service]
Type=simple
User=ferrous-pma
Group=ferrous-pma
WorkingDirectory=${pma_dir}
Environment=PHP_CLI_SERVER_WORKERS=4
EnvironmentFile=/etc/ferrous-panel/pma-worker.env
ExecStart=${php_bin} -S 127.0.0.1:${pma_port} -d upload_max_filesize=128M -d post_max_size=128M -d memory_limit=256M -d max_execution_time=300 -t /www/server ${pma_router}
Restart=always
RestartSec=2
NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=strict
ReadWritePaths=${pma_tmp} /var/lib/ferrous-pma /run/mysqld
ProtectHome=true
CapabilityBoundingSet=
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX
RestrictSUIDSGID=true
LockPersonality=true

[Install]
WantedBy=multi-user.target
EOF_PMA_UNIT
    systemctl daemon-reload 2>/dev/null || true
    systemctl enable ferrous-phpmyadmin.service >/dev/null 2>&1 || true
    systemctl restart ferrous-phpmyadmin.service >/dev/null 2>&1 || true
  else
    systemctl daemon-reload 2>/dev/null || true
  fi
}

if [ "$WEB_ENGINE" = "ferrousx" ]; then
  echo -e "${BLUE}[5/7] Configuring FerrousX web server (ferrousx.env + admin.token + ferrousx.service)...${NC}"
  # Prevent port 80/443 collision if Ubuntu/VPS image had nginx running
  if systemctl is-active --quiet nginx.service 2>/dev/null || systemctl is-enabled --quiet nginx.service 2>/dev/null; then
    echo -e "${CYAN}[*] Stopping & disabling nginx.service so FerrousX exclusively binds ports 80/443...${NC}"
    systemctl disable --now nginx.service 2>/dev/null || true
  fi
  mkdir -p /etc/ferrousx/sites /etc/ferrousx/ssl /run/ferrousx /var/log/ferrousx /var/cache/ferrousx
  chmod 0750 /etc/ferrousx /etc/ferrousx/sites /etc/ferrousx/ssl /run/ferrousx

  if [ ! -f "${FERROUSX_ADMIN_TOKEN_FILE}" ]; then
    (umask 077 && openssl rand -hex 32 > "${FERROUSX_ADMIN_TOKEN_FILE}")
    chmod 0600 "${FERROUSX_ADMIN_TOKEN_FILE}"
  fi

  if [ ! -f "${FERROUSX_ENV_FILE}" ]; then
    cat > "${FERROUSX_ENV_FILE}" <<EOF_FX_ENV
# Managed by FerrousPanel — FerrousX dynamic runtime environment
FERROUSX_CONFIG=/etc/ferrousx/ferrousx.toml
FERROUSX_SITES_DIR=/etc/ferrousx/sites
FERROUSX_ENV_FILE=/etc/ferrousx/ferrousx.env
FERROUSX_CONTROL_SOCKET=/run/ferrousx/panel-admin.sock
FERROUSX_PANEL_UDS=/run/ferrousx/panel-admin.sock
FERROUSX_ADMIN_TOKEN_FILE=/etc/ferrousx/admin.token
FERROUSX_SERVER_IP=${VPS_PUBLIC_IP}
FERROUSX_ENABLE_PHPMYADMIN=true
FERROUSX_PHPMYADMIN_UPSTREAM=127.0.0.1:888
FERROUSX_WORKERS=4
FERROUSX_LOG_LEVEL=info
FERROUSX_ACME_WEBROOT=/www/acme
FERROUSX_TLS_DIR=/etc/ferrousx/ssl
FERROUSX_CACHE_DIR=/var/cache/ferrousx
FERROUSX_SERVER_TOKENS=false
EOF_FX_ENV
    chmod 0640 "${FERROUSX_ENV_FILE}"
  else
    if ! grep -q '^FERROUSX_SERVER_IP=' "${FERROUSX_ENV_FILE}" 2>/dev/null; then
      echo "FERROUSX_SERVER_IP=${VPS_PUBLIC_IP}" >> "${FERROUSX_ENV_FILE}"
    elif [ "${VPS_PUBLIC_IP}" != "127.0.0.1" ]; then
      sed -i "s|^FERROUSX_SERVER_IP=127\.0\.0\.1$|FERROUSX_SERVER_IP=${VPS_PUBLIC_IP}|" "${FERROUSX_ENV_FILE}"
    fi
    if ! grep -q '^FERROUSX_ENABLE_PHPMYADMIN=' "${FERROUSX_ENV_FILE}" 2>/dev/null; then
      echo "FERROUSX_ENABLE_PHPMYADMIN=true" >> "${FERROUSX_ENV_FILE}"
    fi
    if ! grep -q '^FERROUSX_PHPMYADMIN_UPSTREAM=' "${FERROUSX_ENV_FILE}" 2>/dev/null; then
      echo "FERROUSX_PHPMYADMIN_UPSTREAM=127.0.0.1:888" >> "${FERROUSX_ENV_FILE}"
    fi
  fi

  if [ ! -f /etc/ferrousx/ferrousx.toml ]; then
    cat > /etc/ferrousx/ferrousx.toml <<'EOF_FX'
# Managed by FerrousPanel — FerrousX master configuration
worker_threads = 4
bind_http = "0.0.0.0:80"
bind_https = "0.0.0.0:443"
sites_dir = "/etc/ferrousx/sites"
acme_webroot = "/www/acme"
acme_challenge_prefix = "/.well-known/acme-challenge/"
enable_phpmyadmin_route = true
phpmyadmin_upstream = "127.0.0.1:888"
server_tokens = false
EOF_FX
  else
    if ! grep -Eq '^[[:space:]]*enable_phpmyadmin_route[[:space:]]*=' /etc/ferrousx/ferrousx.toml 2>/dev/null; then
      echo 'enable_phpmyadmin_route = true' >> /etc/ferrousx/ferrousx.toml
    fi
    if ! grep -Eq '^[[:space:]]*phpmyadmin_upstream[[:space:]]*=' /etc/ferrousx/ferrousx.toml 2>/dev/null; then
      echo 'phpmyadmin_upstream = "127.0.0.1:888"' >> /etc/ferrousx/ferrousx.toml
    fi
  fi
  setup_phpmyadmin_proxy
  cat > /etc/systemd/system/ferrousx.service <<'EOF_FX_SVC'
[Unit]
Description=FerrousX Pure-Rust HTTP/HTTPS Reverse Proxy & FastCGI Web Server
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=root
Environment=FERROUSX_CONFIG=/etc/ferrousx/ferrousx.toml
EnvironmentFile=-/etc/ferrousx/ferrousx.env
RuntimeDirectory=ferrousx
RuntimeDirectoryMode=0750
ExecStartPre=/usr/local/bin/ferrousx-bin --check-config --config ${FERROUSX_CONFIG}
ExecStart=/usr/local/bin/ferrousx-bin --config ${FERROUSX_CONFIG}
ExecReload=/bin/kill -HUP $MAINPID
Restart=always
RestartSec=2
TimeoutStopSec=15
LimitNOFILE=65535
NoNewPrivileges=true
PrivateTmp=true
ProtectKernelTunables=true
ProtectKernelModules=true
ProtectControlGroups=true
ProtectHome=true
RestrictSUIDSGID=true
LockPersonality=true

[Install]
WantedBy=multi-user.target
EOF_FX_SVC
  systemctl daemon-reload
  systemctl enable --now ferrousx.service
else
  echo -e "${BLUE}[5/7] Configuring Nginx (nginx.service) with /www/acme ACME challenge root & snippets...${NC}"
  # Prevent port 80/443 collision if ferrousx.service was previously running
  if systemctl is-active --quiet ferrousx.service 2>/dev/null || systemctl is-enabled --quiet ferrousx.service 2>/dev/null; then
    echo -e "${CYAN}[*] Stopping & disabling ferrousx.service so Nginx exclusively binds ports 80/443...${NC}"
    systemctl disable --now ferrousx.service 2>/dev/null || true
  fi

  mkdir -p /etc/nginx/sites-available /etc/nginx/sites-enabled /etc/nginx/conf.d /etc/nginx/snippets /www/acme/.well-known/acme-challenge
  chown -R www-data:www-data /www/acme 2>/dev/null || true

  # Ensure standard fastcgi-php.conf snippet exists for PHP-FPM sites on all Debian/Ubuntu variants
  if [ ! -f /etc/nginx/snippets/fastcgi-php.conf ]; then
    cat > /etc/nginx/snippets/fastcgi-php.conf <<'EOF_NGX_PHP'
# Managed by FerrousPanel — fallback FastCGI PHP snippet
fastcgi_split_path_info ^(.+?\.php)(/.*)$;
try_files $fastcgi_script_name =404;
set $path_info $fastcgi_path_info;
fastcgi_param PATH_INFO $path_info;
fastcgi_index index.php;
include fastcgi.conf;
EOF_NGX_PHP
  fi

  # Safe global upload/domain bucket defaults (only directives not duplicated in stock nginx.conf)
  if [ ! -f /etc/nginx/conf.d/ferrous-defaults.conf ]; then
    {
      echo "# Managed by FerrousPanel — safe global Nginx defaults"
      if ! grep -Eq '^[[:space:]]*client_max_body_size[[:space:]]' /etc/nginx/nginx.conf 2>/dev/null; then
        echo "client_max_body_size 128m;"
      fi
      if ! grep -Eq '^[[:space:]]*server_names_hash_bucket_size[[:space:]]' /etc/nginx/nginx.conf 2>/dev/null; then
        echo "server_names_hash_bucket_size 128;"
      fi
    } > /etc/nginx/conf.d/ferrous-defaults.conf
    if ! nginx -t >/dev/null 2>&1; then
      rm -f /etc/nginx/conf.d/ferrous-defaults.conf
    fi
  fi

  # Upgrade stock untouched Ubuntu default vhost (or existing FerrousPanel default vhost)
  NGX_DEFAULT_TARGET="$(readlink -f /etc/nginx/sites-enabled/default 2>/dev/null || true)"
  if [ "$NGX_DEFAULT_TARGET" = "/etc/nginx/sites-available/default" ] || \
     { [ "$NGX_DEFAULT_TARGET" = "/etc/nginx/sites-available/ferrous-default.conf" ] && \
       head -n 1 /etc/nginx/sites-available/ferrous-default.conf 2>/dev/null | grep -q 'Managed by FerrousPanel' && \
       { ! grep -q 'FPDatabase' /etc/nginx/sites-available/ferrous-default.conf 2>/dev/null || \
         ! grep -q '/www/server/default' /etc/nginx/sites-available/ferrous-default.conf 2>/dev/null; }; }; then
    cat > /etc/nginx/sites-available/ferrous-default.conf <<'EOF_NGX_DEF'
# Managed by FerrousPanel — Default catch-all vhost (/FPDatabase/ /phpmyadmin/ /pgadmin/)
server {
    listen 80 default_server;
    listen [::]:80 default_server;
    server_name _;

    root /www/server/default;
    index index.html;
    server_tokens off;

    proxy_set_header Host $http_host;
    proxy_set_header X-Real-IP $remote_addr;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Forwarded-Proto $scheme;

    location ^~ /.well-known/acme-challenge/ {
        root /www/acme;
        default_type "text/plain";
        try_files $uri =404;
    }

    location ~* ^/(FPDatabase|FPbatase|phpadmin|phpmyadmin|pgadmin)$ {
        return 301 $scheme://$http_host$uri/;
    }

    location ~* ^/(FPDatabase|FPbatase|phpadmin|phpmyadmin|pgadmin)/ {
        proxy_pass http://127.0.0.1:888;
    }

    location / {
        try_files $uri $uri/ /index.html;
    }
}
EOF_NGX_DEF
    ln -sf /etc/nginx/sites-available/ferrous-default.conf /etc/nginx/sites-enabled/default
  fi

  setup_phpmyadmin_proxy
  nginx -t
  systemctl enable nginx.service
  systemctl restart nginx.service
fi

# ==============================================================================
# [6/7] Initialize Argon2id 0600 Credentials, Auto-TLS HTTPS, SQLite & systemd
# ==============================================================================
echo -e "${BLUE}[6/7] Initializing Argon2id credentials, native Rustls HTTPS, SQLite store, and systemd unit...${NC}"
PANEL_SSL_DIR="/etc/ferrous-panel/ssl"
PANEL_SSL_CERT="${PANEL_SSL_DIR}/fullchain.pem"
PANEL_SSL_KEY="${PANEL_SSL_DIR}/privkey.pem"
PANEL_TLS_ENABLED=false
PANEL_TLS_PROVIDER="Disabled (local-only HTTP)"
SECURE_COOKIE="false"

ensure_panel_tls_cert() {
  mkdir -p "${PANEL_SSL_DIR}"
  chmod 0700 "${PANEL_SSL_DIR}"
  if [ -n "${CUSTOM_DOMAIN}" ] \
    && [ -f "/etc/letsencrypt/live/${CUSTOM_DOMAIN}/fullchain.pem" ] \
    && [ -f "/etc/letsencrypt/live/${CUSTOM_DOMAIN}/privkey.pem" ]; then
    cp -fL "/etc/letsencrypt/live/${CUSTOM_DOMAIN}/fullchain.pem" "${PANEL_SSL_CERT}"
    cp -fL "/etc/letsencrypt/live/${CUSTOM_DOMAIN}/privkey.pem" "${PANEL_SSL_KEY}"
    chmod 0644 "${PANEL_SSL_CERT}"
    chmod 0600 "${PANEL_SSL_KEY}"
    PANEL_TLS_PROVIDER="Let's Encrypt (${CUSTOM_DOMAIN})"
    return 0
  fi
  if [ -s "${PANEL_SSL_CERT}" ] && [ -s "${PANEL_SSL_KEY}" ]; then
    chmod 0644 "${PANEL_SSL_CERT}"
    chmod 0600 "${PANEL_SSL_KEY}"
    PANEL_TLS_PROVIDER="Existing TLS certificate (${PANEL_SSL_CERT})"
    return 0
  fi
  if ! command -v openssl >/dev/null 2>&1; then
    return 1
  fi
  local cn="${CUSTOM_DOMAIN:-${VPS_PUBLIC_IP:-ferrous-panel.local}}"
  local san_list="IP:127.0.0.1,DNS:localhost"
  if [[ "${VPS_PUBLIC_IP:-}" =~ ^[0-9]{1,3}(\.[0-9]{1,3}){3}$ ]] && [ "${VPS_PUBLIC_IP}" != "127.0.0.1" ]; then
    san_list="IP:${VPS_PUBLIC_IP},${san_list}"
  fi
  if [[ "${VPS_LOCAL_IP:-}" =~ ^[0-9]{1,3}(\.[0-9]{1,3}){3}$ ]] \
    && [ "${VPS_LOCAL_IP}" != "127.0.0.1" ] \
    && [ "${VPS_LOCAL_IP}" != "${VPS_PUBLIC_IP:-}" ]; then
    san_list="${san_list},IP:${VPS_LOCAL_IP}"
  fi
  if [ -n "${CUSTOM_DOMAIN}" ]; then
    san_list="${san_list},DNS:${CUSTOM_DOMAIN}"
  fi
  local tmp_cert="${PANEL_SSL_DIR}/fullchain.tmp.$$"
  local tmp_key="${PANEL_SSL_DIR}/privkey.tmp.$$"
  if (umask 077 && openssl req -x509 -nodes -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 \
        -days 825 -sha256 -subj "/CN=${cn}/O=FerrousPanel" \
        -addext "basicConstraints=critical,CA:FALSE" \
        -addext "keyUsage=critical,digitalSignature,keyEncipherment" \
        -addext "extendedKeyUsage=serverAuth" \
        -addext "subjectAltName=${san_list}" \
        -keyout "${tmp_key}" -out "${tmp_cert}" >/dev/null 2>&1) \
    || (umask 077 && openssl req -x509 -nodes -newkey rsa:2048 \
        -days 825 -sha256 -subj "/CN=${cn}/O=FerrousPanel" \
        -addext "subjectAltName=${san_list}" \
        -keyout "${tmp_key}" -out "${tmp_cert}" >/dev/null 2>&1); then
    chmod 0644 "${tmp_cert}"
    chmod 0600 "${tmp_key}"
    mv -f "${tmp_cert}" "${PANEL_SSL_CERT}"
    mv -f "${tmp_key}" "${PANEL_SSL_KEY}"
    PANEL_TLS_PROVIDER="Self-Signed ECDSA P-256 SAN (upgrade anytime: sudo fp ssl <panel-domain>)"
    return 0
  fi
  rm -f "${tmp_cert}" "${tmp_key}" 2>/dev/null || true
  return 1
}

if [ "${PANEL_BIND}" != "127.0.0.1" ] && [ "${PANEL_BIND}" != "::1" ]; then
  if [ "${ALLOW_INSECURE_HTTP}" = true ]; then
    PANEL_TLS_ENABLED=false
    SECURE_COOKIE="false"
    PANEL_TLS_PROVIDER="Disabled via --allow-insecure-http (NOT recommended)"
    echo -e "${YELLOW}[WARNING] FERROUS_SECURE_COOKIE=false vì --allow-insecure-http được bật trên ${PANEL_BIND}:${PANEL_PORT}.${NC}" >&2
  elif ensure_panel_tls_cert; then
    PANEL_TLS_ENABLED=true
    SECURE_COOKIE="true"
    echo -e "${GREEN}[+] Native Rustls HTTPS ready: ${PANEL_TLS_PROVIDER}${NC}"
  else
    echo -e "${RED}[ERROR] Failed to provision TLS certificate for public bind ${PANEL_BIND}:${PANEL_PORT}.${NC}" >&2
    echo -e "${YELLOW}Refusing to expose unencrypted admin panel to the public internet. Install openssl, use --local-only, or pass --allow-insecure-http behind an external HTTPS reverse proxy.${NC}" >&2
    exit 1
  fi
else
  if [ -n "${CUSTOM_DOMAIN}" ] \
    && [ -f "/etc/letsencrypt/live/${CUSTOM_DOMAIN}/fullchain.pem" ] \
    && [ -f "/etc/letsencrypt/live/${CUSTOM_DOMAIN}/privkey.pem" ]; then
    if ensure_panel_tls_cert; then
      PANEL_TLS_ENABLED=true
      SECURE_COOKIE="true"
    fi
  elif [ -s "${PANEL_SSL_CERT}" ] && [ -s "${PANEL_SSL_KEY}" ]; then
    PANEL_TLS_ENABLED=true
    SECURE_COOKIE="true"
    PANEL_TLS_PROVIDER="Existing TLS certificate (${PANEL_SSL_CERT})"
  fi
fi

{
  cat <<EOF_ENV
FERROUS_MODE=production
FERROUS_BIND=${PANEL_BIND}
FERROUS_PORT=${PANEL_PORT}
FERROUS_DATA_DIR=${DATA_DIR}
FERROUS_WWWROOT=${WWWROOT}
FERROUS_BACKUPS_DIR=${BACKUPS_DIR}
FERROUS_SYSTEMD_DIR=/etc/systemd/system
FERROUS_ADMIN_USER=${ADMIN_USER}
FERROUS_SECURITY_ENTRANCE=${SECURITY_ENTRANCE}
FERROUS_CUSTOM_DOMAIN=${CUSTOM_DOMAIN}
FERROUS_PUBLIC_IP=${VPS_PUBLIC_IP}
FERROUS_SECURE_COOKIE=${SECURE_COOKIE}
FERROUS_TRUSTED_PROXIES=127.0.0.1,::1
RUSTUP_HOME=${RUSTUP_HOME}
CARGO_HOME=${CARGO_HOME}
RUST_LOG=info,actix_web=info
EOF_ENV
  if [ "${PANEL_TLS_ENABLED}" = true ]; then
    echo "FERROUS_SSL_CERT=${PANEL_SSL_CERT}"
    echo "FERROUS_SSL_KEY=${PANEL_SSL_KEY}"
  fi
} > "${ENV_FILE}"
chmod 0600 "${ENV_FILE}"

INIT_OUTPUT="$("${BIN_PANEL}" \
  --data-dir "${DATA_DIR}" \
  --wwwroot "${WWWROOT}" \
  --admin-username "${ADMIN_USER}" \
  fp init --engine "${WEB_ENGINE}")"
echo "${INIT_OUTPUT}"

GENERATED_PASS="$(printf '%s\n' "${INIT_OUTPUT}" | awk '/Password[[:space:]]*:/ {print $3; exit}' || true)"

# If user explicitly chose a different admin username on an already-initialized VPS, apply it cleanly
CURRENT_STORED_USER="$(printf '%s\n' "${INIT_OUTPUT}" | awk '/Username[[:space:]]*:/ {print $3; exit}' || true)"
if [ -n "${CURRENT_STORED_USER}" ] && [ "${CURRENT_STORED_USER}" != "${ADMIN_USER}" ]; then
  "${BIN_PANEL}" \
    --data-dir "${DATA_DIR}" \
    --wwwroot "${WWWROOT}" \
    fp username "${ADMIN_USER}"
fi

# If user entered a custom password interactively, pass it via stdin (never via CLI args)
if [ -n "${CUSTOM_ADMIN_PASS}" ]; then
  printf '%s\n%s\n' "${CUSTOM_ADMIN_PASS}" "${CUSTOM_ADMIN_PASS}" | "${BIN_PANEL}" \
    --data-dir "${DATA_DIR}" \
    --wwwroot "${WWWROOT}" \
    --admin-username "${ADMIN_USER}" \
    fp passwd >/dev/null
  GENERATED_PASS="(custom password set during install)"
  unset CUSTOM_ADMIN_PASS
fi

cat > /etc/systemd/system/ferrous-panel.service <<'EOF_SVC'
[Unit]
Description=FerrousPanel Pure-Rust VPS Control Plane
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=root
EnvironmentFile=-/etc/ferrous-panel/panel.env
ExecStart=/usr/local/bin/ferrous-panel serve
Restart=always
RestartSec=2
TimeoutStopSec=15
LimitNOFILE=65535
NoNewPrivileges=true
PrivateTmp=true
ProtectKernelTunables=true
ProtectKernelModules=true
ProtectControlGroups=true
RestrictSUIDSGID=true
LockPersonality=true

[Install]
WantedBy=multi-user.target
EOF_SVC

systemctl daemon-reload
systemctl enable --now ferrous-panel.service
systemctl restart ferrous-panel.service

# Wait up to 5s for /api/health to respond
HEALTH_PROBE_HOST="${PANEL_BIND}"
if [ "${HEALTH_PROBE_HOST}" = "0.0.0.0" ] || [ "${HEALTH_PROBE_HOST}" = "::" ]; then
  HEALTH_PROBE_HOST="127.0.0.1"
fi
PANEL_SCHEME="http"
if [ "${PANEL_TLS_ENABLED}" = true ]; then
  PANEL_SCHEME="https"
fi
for _ in $(seq 1 25); do
  if [ "${PANEL_TLS_ENABLED}" = true ]; then
    if curl -kfsS "https://${HEALTH_PROBE_HOST}:${PANEL_PORT}/api/health" >/dev/null 2>&1; then
      break
    fi
  elif curl -fsS "http://${HEALTH_PROBE_HOST}:${PANEL_PORT}/api/health" >/dev/null 2>&1; then
    break
  fi
  sleep 0.2
done

# ==============================================================================
# [7/7] Configure UFW Firewall & Fail2ban (Public Ports Only; Internal Loopback)
# ==============================================================================
echo -e "${BLUE}[7/7] Configuring UFW firewall (SSH + 80 + 443 + Panel HTTPS ${PANEL_PORT}) & Fail2ban...${NC}"
ACTIVE_SSH_PORT="$(ss -tlnp 2>/dev/null | grep -E 'sshd|ssh' | awk '{print $4}' | awk -F':' '{print $NF}' | grep -E '^[0-9]+$' | head -n 1 || true)"
ACTIVE_SSH_PORT="${ACTIVE_SSH_PORT:-22}"
ufw allow "${ACTIVE_SSH_PORT}/tcp" comment 'SSH' >/dev/null 2>&1 || true
ufw allow 80/tcp comment 'HTTP' >/dev/null 2>&1 || true
ufw allow 443/tcp comment 'HTTPS' >/dev/null 2>&1 || true
if [ "$WEB_ENGINE" = "ferrousx" ]; then
  ufw allow 443/udp comment 'HTTP3-QUIC' >/dev/null 2>&1 || true
fi
if [ "${PANEL_BIND}" != "127.0.0.1" ] && [ "${PANEL_BIND}" != "::1" ]; then
  ufw allow "${PANEL_PORT}/tcp" comment 'FerrousPanel-HTTPS' >/dev/null 2>&1 || true
fi
ufw default deny incoming >/dev/null 2>&1 || true
ufw default allow outgoing >/dev/null 2>&1 || true
ufw --force enable >/dev/null 2>&1 || true
systemctl enable --now fail2ban >/dev/null 2>&1 || true

echo ""
echo -e "${GREEN}==============================================================================${NC}"
echo -e "${GREEN}${BOLD}  FerrousPanel Installed Cleanly (100% Pure-Rust + Cargo stable)${NC}"
echo -e "${GREEN}==============================================================================${NC}"
echo -e "  Binary            : ${BIN_PANEL} (embedded dist/ SPA)"
echo -e "  CLI Symlinks      : fp / ferrous -> ${BIN_PANEL}"
echo -e "  Rust Toolchain    : $(cargo --version 2>/dev/null || echo 'prebuilt')"
echo -e "  JS/CSS Zero-Node  : bun=$(/usr/local/bin/bun --version 2>/dev/null || echo 'not-installed') | tailwindcss=$([ -x /usr/local/bin/tailwindcss ] && echo 'v4-standalone' || echo 'not-installed') (Node.js NOT required)"
echo -e "  Web Engine        : ${WEB_ENGINE}"
if [ "$WEB_ENGINE" = "ferrousx" ]; then
  echo -e "  FerrousX Binary   : ${BIN_FERROUSX} (CLI: ${BIN_FERROUSX_CTL} / fx)"
  echo -e "  FerrousX Env/Tok  : ${FERROUSX_ENV_FILE} (0640) | ${FERROUSX_ADMIN_TOKEN_FILE} (0600)"
else
  NGINX_VER="$(nginx -v 2>&1 | sed 's|.*nginx/||' || echo 'installed')"
  echo -e "  Nginx Version     : ${NGINX_VER} (/etc/nginx/sites-enabled)"
fi
if [ "${PANEL_BIND}" = "127.0.0.1" ] || [ "${PANEL_BIND}" = "::1" ]; then
  echo -e "  Panel Listen Addr : ${PANEL_SCHEME}://${PANEL_BIND}:${PANEL_PORT}${SECURITY_ENTRANCE} (local-only)"
  echo -e "  SSH Tunnel Access : ssh -N -L ${PANEL_PORT}:${HEALTH_PROBE_HOST}:${PANEL_PORT} root@${VPS_PUBLIC_IP}"
else
  echo -e "  Internet Panel URL: ${BOLD}${PANEL_SCHEME}://${CUSTOM_DOMAIN:-${VPS_PUBLIC_IP}}:${PANEL_PORT}${SECURITY_ENTRANCE}${NC}"
  echo -e "  Internal Panel URL: ${PANEL_SCHEME}://${VPS_LOCAL_IP}:${PANEL_PORT}${SECURITY_ENTRANCE}"
  echo -e "  Panel TLS / HTTPS : ${PANEL_TLS_PROVIDER}"
  echo -e "  Trusted SSL Upgrade: Run '${BOLD}sudo fp ssl ${CUSTOM_DOMAIN:-<panel-domain>}${NC}' (or 'sudo fp 18') for Let's Encrypt on :${PANEL_PORT}"
  echo -e "  FPSql & Database  : ${PANEL_SCHEME}://${CUSTOM_DOMAIN:-${VPS_PUBLIC_IP}}:${PANEL_PORT}/FPDatabase/ | Myphpadmin: ${PANEL_SCHEME}://${CUSTOM_DOMAIN:-${VPS_PUBLIC_IP}}:${PANEL_PORT}/phpmyadmin/ | pgAdmin 4: ${PANEL_SCHEME}://${CUSTOM_DOMAIN:-${VPS_PUBLIC_IP}}:${PANEL_PORT}/pgadmin/"
  echo -e "  Internal Services : 127.0.0.1:888 / 18889 / 18890 / 3306 / 5432 (loopback-only, UFW deny incoming)"
fi
echo -e "  Admin Username    : ${BOLD}${ADMIN_USER}${NC}"
if [ -n "${GENERATED_PASS}" ] && [[ "${GENERATED_PASS}" != "(already"* ]]; then
  echo -e "  Admin Password    : ${BOLD}${GENERATED_PASS}${NC} (SHOWN ONCE ONLY)"
else
  echo -e "  Admin Password    : (already set; run 'sudo fp passwd' to change)"
fi
echo -e "  Credentials Hash  : ${DATA_DIR}/admin.credentials.json (mode 0600, Argon2id)"
echo -e "  Panel Env Config  : ${ENV_FILE} (mode 0600)"
echo -e "  CLI Toolbox       : sudo fp        (or: sudo fp ssl / sudo fp port / sudo fp passwd / sudo fp status)"
echo -e "${GREEN}==============================================================================${NC}"
