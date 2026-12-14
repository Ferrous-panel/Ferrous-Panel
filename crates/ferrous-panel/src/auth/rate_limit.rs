use crate::config::Config;
use crate::error::PanelError;
use actix_web::HttpRequest;
use chrono::Utc;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;

const MAX_FAILED_ATTEMPTS: usize = 5;
const WINDOW_SECS: i64 = 15 * 60;
const MAX_TRACKED_IPS: usize = 4096;

/// Extracts the real client IP address, honoring forwarded headers (`CF-Connecting-IP`,
/// `X-Real-IP`, `X-Forwarded-For`) ONLY when the direct TCP peer is explicitly listed
/// in `Config::trusted_proxies`.
#[must_use]
pub fn extract_client_ip(req: &HttpRequest, config: &Config) -> String {
    let peer_ip = req
        .peer_addr()
        .map(|addr| addr.ip().to_string())
        .unwrap_or_else(|| "127.0.0.1".to_string());

    if !config.is_trusted_proxy(&peer_ip) {
        return peer_ip;
    }

    for hdr_name in ["cf-connecting-ip", "x-real-ip"] {
        if let Some(raw) = req
            .headers()
            .get(hdr_name)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
        {
            if let Ok(parsed) = raw.parse::<IpAddr>() {
                return parsed.to_string();
            }
        }
    }

    if let Some(xff) = req
        .headers()
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
    {
        if let Some(first) = xff.split(',').next().map(str::trim) {
            if let Ok(parsed) = first.parse::<IpAddr>() {
                return parsed.to_string();
            }
        }
    }

    peer_ip
}

/// Returns true when the request arrived directly over HTTPS or via a trusted proxy
/// declaring `X-Forwarded-Proto: https` / Cloudflare `CF-Visitor` HTTPS.
#[must_use]
pub fn request_is_https(req: &HttpRequest, config: &Config) -> bool {
    // Use Actix listener TLS state (`app_config().secure()`), NOT `connection_info().scheme()`,
    // because Actix `ConnectionInfo::scheme()` trusts `X-Forwarded-Proto` from any peer.
    if req.app_config().secure() {
        return true;
    }
    let peer_ip = req
        .peer_addr()
        .map(|addr| addr.ip().to_string())
        .unwrap_or_else(|| "127.0.0.1".to_string());
    if !config.is_trusted_proxy(&peer_ip) {
        return false;
    }
    if let Some(proto) = req.headers().get("x-forwarded-proto") {
        if let Ok(s) = proto.to_str() {
            if s.split(',')
                .next()
                .map(str::trim)
                .is_some_and(|p| p.eq_ignore_ascii_case("https"))
            {
                return true;
            }
        }
    }
    if let Some(cf) = req.headers().get("cf-visitor").and_then(|v| v.to_str().ok()) {
        if cf.to_ascii_lowercase().contains("\"https\"") {
            return true;
        }
    }
    false
}

/// Resolves the effective HTTP `Host` authority from peer IP and headers, honoring
/// `X-Forwarded-Host` ONLY when `peer_ip` belongs to `Config::trusted_proxies`.
#[must_use]
pub fn effective_host_from_parts(
    peer_ip: &str,
    headers: &actix_web::http::header::HeaderMap,
    config: &Config,
) -> String {
    if config.is_trusted_proxy(peer_ip) {
        if let Some(xfh) = headers
            .get("x-forwarded-host")
            .and_then(|v| v.to_str().ok())
            .and_then(|raw| raw.split(',').next())
            .map(str::trim)
            .filter(|h| !h.is_empty() && !h.contains('\r') && !h.contains('\n'))
        {
            return xfh.to_string();
        }
    }
    headers
        .get(actix_web::http::header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|h| !h.is_empty() && !h.contains('\r') && !h.contains('\n'))
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| "localhost".to_string())
}

/// Resolves the effective HTTP `Host` authority, honoring `X-Forwarded-Host` ONLY when
/// the TCP peer belongs to `Config::trusted_proxies`, and falling back to HTTP/2 `:authority`
/// (`req.uri().authority()`) when the HTTP/1.1 `Host` header is absent.
#[must_use]
pub fn effective_request_host(req: &HttpRequest, config: &Config) -> String {
    let peer_ip = req
        .peer_addr()
        .map(|addr| addr.ip().to_string())
        .unwrap_or_else(|| "127.0.0.1".to_string());
    if config.is_trusted_proxy(&peer_ip) {
        if let Some(xfh) = req
            .headers()
            .get("x-forwarded-host")
            .and_then(|v| v.to_str().ok())
            .and_then(|raw| raw.split(',').next())
            .map(str::trim)
            .filter(|h| !h.is_empty() && !h.contains('\r') && !h.contains('\n'))
        {
            return xfh.to_string();
        }
    }
    if let Some(host) = req
        .headers()
        .get(actix_web::http::header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|h| !h.is_empty() && !h.contains('\r') && !h.contains('\n'))
    {
        return host.to_string();
    }
    if let Some(auth) = req
        .uri()
        .authority()
        .map(|a| a.as_str().trim())
        .filter(|h| !h.is_empty() && !h.contains('\r') && !h.contains('\n'))
    {
        return auth.to_string();
    }
    effective_host_from_parts(&peer_ip, req.headers(), config)
}

/// Checks whether `client_ip_str` matches a comma/space/newline-delimited allowlist containing
/// wildcards (`*`, `any`, `0.0.0.0/0`, `::/0`), exact IPv4/IPv6 addresses, or IPv4/IPv6 CIDRs.
#[must_use]
pub fn ip_matches_allowlist(client_ip_str: &str, raw_allowlist: &str) -> bool {
    let trimmed = raw_allowlist.trim();
    if trimmed.is_empty()
        || trimmed.contains("Pure-Rust")
        || trimmed == "*"
        || trimmed.eq_ignore_ascii_case("any")
        || trimmed == "0.0.0.0/0"
        || trimmed == "::/0"
    {
        return true;
    }

    let client_ip: Option<IpAddr> = client_ip_str.trim().parse().ok();
    for entry in trimmed.split([',', ';', ' ', '\n', '\r']).map(str::trim) {
        if entry.is_empty() {
            continue;
        }
        if entry == "*" || entry.eq_ignore_ascii_case("any") || entry == "0.0.0.0/0" || entry == "::/0"
        {
            return true;
        }
        if entry == client_ip_str {
            return true;
        }
        // Handle IPv4:port notation without breaking bare IPv6 literals.
        if entry.matches(':').count() == 1 {
            if let Some((host_part, _)) = entry.split_once(':') {
                if host_part == client_ip_str {
                    return true;
                }
            }
        }
        if let (Some(c_ip), Ok(allowed_ip)) = (client_ip, entry.parse::<IpAddr>()) {
            if c_ip == allowed_ip {
                return true;
            }
        }
        if let Some((net_str, prefix_str)) = entry.split_once('/') {
            let Ok(prefix) = prefix_str.trim().parse::<u32>() else {
                continue;
            };
            match (client_ip, net_str.trim().parse::<IpAddr>()) {
                (Some(IpAddr::V4(v4)), Ok(IpAddr::V4(net_v4))) if prefix <= 32 => {
                    let mask = if prefix == 0 {
                        0u32
                    } else {
                        !0u32 << (32 - prefix)
                    };
                    if (u32::from(v4) & mask) == (u32::from(net_v4) & mask) {
                        return true;
                    }
                }
                (Some(IpAddr::V6(v6)), Ok(IpAddr::V6(net_v6))) if prefix <= 128 => {
                    let mask = if prefix == 0 {
                        0u128
                    } else {
                        !0u128 << (128 - prefix)
                    };
                    if (u128::from(v6) & mask) == (u128::from(net_v6) & mask) {
                        return true;
                    }
                }
                _ => {}
            }
        }
    }
    false
}

/// Bounded per-IP sliding-window rate limiter enforcing max 5 failed logins per 15 minutes
/// while capping in-memory tracked IPs to prevent memory exhaustion under distributed attacks.
#[derive(Debug, Default)]
pub struct LoginRateLimiter {
    attempts: Mutex<HashMap<String, Vec<i64>>>,
}

impl LoginRateLimiter {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn prune_locked(map: &mut HashMap<String, Vec<i64>>, cutoff: i64) {
        map.retain(|_, timestamps| {
            timestamps.retain(|&ts| ts > cutoff);
            !timestamps.is_empty()
        });
        while map.len() >= MAX_TRACKED_IPS {
            let oldest_key = map
                .iter()
                .min_by_key(|(_, ts)| ts.last().copied().unwrap_or(0))
                .map(|(k, _)| k.clone());
            if let Some(key) = oldest_key {
                map.remove(&key);
            } else {
                break;
            }
        }
    }

    /// Rejects requests with HTTP 429 when an IP already reached 5 failures in the last 15 minutes.
    pub fn check(&self, ip: &str) -> Result<(), PanelError> {
        let now = Utc::now().timestamp();
        let cutoff = now - WINDOW_SECS;

        let mut guard = self
            .attempts
            .lock()
            .map_err(|_| PanelError::Internal("rate limiter state unavailable".to_string()))?;

        if let Some(timestamps) = guard.get_mut(ip) {
            timestamps.retain(|&ts| ts > cutoff);
            if timestamps.len() >= MAX_FAILED_ATTEMPTS {
                let oldest = timestamps.first().copied().unwrap_or(now);
                let retry_after = (oldest + WINDOW_SECS - now).max(1);
                return Err(PanelError::RateLimited {
                    retry_after_secs: retry_after,
                });
            }
            if timestamps.is_empty() {
                guard.remove(ip);
            }
        }
        Ok(())
    }

    /// Records a failed authentication attempt for the source IP.
    pub fn record_failure(&self, ip: &str) -> Result<(), PanelError> {
        let now = Utc::now().timestamp();
        let cutoff = now - WINDOW_SECS;

        let mut guard = self
            .attempts
            .lock()
            .map_err(|_| PanelError::Internal("rate limiter state unavailable".to_string()))?;

        if !guard.contains_key(ip) && guard.len() >= MAX_TRACKED_IPS {
            Self::prune_locked(&mut guard, cutoff);
        }

        let entry = guard.entry(ip.to_string()).or_default();
        entry.retain(|&ts| ts > cutoff);
        entry.push(now);
        Ok(())
    }

    /// Resets failure counter for an IP after a successful authentication.
    pub fn clear(&self, ip: &str) -> Result<(), PanelError> {
        let mut guard = self
            .attempts
            .lock()
            .map_err(|_| PanelError::Internal("rate limiter state unavailable".to_string()))?;
        guard.remove(ip);
        Ok(())
    }
}
