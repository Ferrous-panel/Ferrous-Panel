use crate::state::AppState;
use actix_web::body::{EitherBody, MessageBody};
use actix_web::dev::{ServiceRequest, ServiceResponse};
use actix_web::http::header::{HeaderMap, HeaderName, HeaderValue};
use actix_web::http::{header, Method};
use actix_web::middleware::Next;
use actix_web::{web, HttpMessage, HttpResponse};
use serde::Serialize;

pub const SESSION_COOKIE_NAME: &str = "fp_admin_token";

/// Authenticated administrator identity attached to request extensions after verification.
#[derive(Debug, Clone)]
pub struct AuthenticatedUser {
    pub username: String,
    pub csrf_token: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenSource {
    Header,
    Cookie,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UnauthorizedBody<'a> {
    success: bool,
    authenticated: bool,
    expired: bool,
    status: u16,
    error: &'a str,
    request_id: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ForbiddenBody<'a> {
    success: bool,
    status: u16,
    error: &'a str,
    request_id: String,
}

fn is_public_api_route(method: &Method, path: &str) -> bool {
    (method == Method::GET
        && matches!(
            path,
            "/api/health"
                | "/FPDatabase/api/health"
                | "/fpdatabase/api/health"
                | "/FPbatase/api/health"
                | "/fpbatase/api/health"
                | "/phpadmin/api/health"
                | "/phpmyadmin/api/health"
                | "/pgadmin/api/health"
        ))
        || (method == Method::POST
            && matches!(
                path,
                "/api/auth/login"
                    | "/FPDatabase/api/auth/login"
                    | "/fpdatabase/api/auth/login"
                    | "/FPbatase/api/auth/login"
                    | "/fpbatase/api/auth/login"
                    | "/phpadmin/api/auth/login"
                    | "/phpmyadmin/api/auth/login"
                    | "/pgadmin/api/auth/login"
            ))
}

fn is_state_changing_method(method: &Method) -> bool {
    matches!(
        *method,
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    )
}

fn is_embeddable_db_route(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower == "/fpdatabase"
        || lower.starts_with("/fpdatabase/")
        || lower == "/fpbatase"
        || lower.starts_with("/fpbatase/")
        || lower == "/phpmyadmin"
        || lower.starts_with("/phpmyadmin/")
        || lower == "/phpadmin"
        || lower.starts_with("/phpadmin/")
        || lower == "/pgadmin"
        || lower.starts_with("/pgadmin/")
}

/// Inserts context-aware HTTP security response headers if not already present.
pub fn attach_security_headers_with_context(
    headers: &mut HeaderMap,
    path: &str,
    is_https: bool,
) {
    let embeddable = is_embeddable_db_route(path);
    let frame_opt = if embeddable { "SAMEORIGIN" } else { "DENY" };
    let frame_ancestors = if embeddable { "'self'" } else { "'none'" };
    let csp = format!(
        "default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; connect-src 'self' ws: wss:; frame-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors {frame_ancestors}"
    );
    let mut pairs: Vec<(&str, &str)> = vec![
        ("x-content-type-options", "nosniff"),
        ("x-frame-options", frame_opt),
        ("referrer-policy", "strict-origin-when-cross-origin"),
        ("permissions-policy", "camera=(), microphone=(), geolocation=()"),
        ("cross-origin-opener-policy", "same-origin"),
        ("cross-origin-resource-policy", "same-origin"),
        ("content-security-policy", csp.as_str()),
    ];
    if is_https {
        pairs.push((
            "strict-transport-security",
            "max-age=31536000; includeSubDomains",
        ));
    }
    for (name, val) in pairs {
        if let (Ok(hdr_name), Ok(hdr_val)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(val),
        ) {
            if !headers.contains_key(&hdr_name) {
                headers.insert(hdr_name, hdr_val);
            }
        }
    }
}

/// Inserts baseline HTTP security response headers if not already present.
pub fn attach_security_headers(headers: &mut HeaderMap) {
    attach_security_headers_with_context(headers, "/", false);
}

/// Global middleware enforcing strict same-origin CORS rejection and context-aware security headers.
pub async fn security_headers_middleware<B>(
    req: ServiceRequest,
    next: Next<B>,
) -> Result<ServiceResponse<EitherBody<B>>, actix_web::Error>
where
    B: MessageBody,
{
    let req_path = req.path().to_string();
    let state_opt = req.app_data::<web::Data<AppState>>().cloned();
    let is_https = state_opt.as_ref().is_some_and(|st| {
        st.config.secure_cookie
            || crate::auth::rate_limit::request_is_https(req.request(), &st.config)
    });

    if req_path != "/api/health" {
        if let Some(ref st) = state_opt {
            let client_ip = crate::auth::rate_limit::extract_client_ip(req.request(), &st.config);
            if !st.is_admin_ip_allowed(&client_ip) {
                let mut resp = HttpResponse::Forbidden().json(ForbiddenBody {
                    success: false,
                    status: 403,
                    error: "Access denied by panel admin IP allowlist",
                    request_id: crate::error::next_request_id(),
                });
                attach_security_headers_with_context(resp.headers_mut(), &req_path, is_https);
                return Ok(req.into_response(resp).map_into_right_body());
            }
        }
    }

    let has_origin = req.headers().contains_key(header::ORIGIN);
    let enforce_cors = has_origin
        && (*req.method() == Method::OPTIONS
            || req_path.starts_with("/api/")
            || is_state_changing_method(req.method()));
    if enforce_cors {
        let allowed = state_opt
            .as_ref()
            .map(|st| origin_matches_host(&req, &st.config))
            .unwrap_or_else(|| {
                let fallback_cfg = crate::config::Config::for_test(
                    std::path::PathBuf::from("/tmp"),
                    std::path::PathBuf::from("/tmp"),
                );
                origin_matches_host(&req, &fallback_cfg)
            });
        if !allowed {
            let mut resp = HttpResponse::Forbidden().json(ForbiddenBody {
                success: false,
                status: 403,
                error: "Untrusted cross-origin request rejected",
                request_id: crate::error::next_request_id(),
            });
            attach_security_headers_with_context(resp.headers_mut(), &req_path, is_https);
            return Ok(req.into_response(resp).map_into_right_body());
        }
    }

    let mut res = next.call(req).await?;
    attach_security_headers_with_context(res.headers_mut(), &req_path, is_https);
    Ok(res.map_into_left_body())
}

fn extract_authority_from_url(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))?;
    let authority = rest.split('/').next().unwrap_or("").trim();
    if authority.is_empty() {
        None
    } else {
        Some(authority)
    }
}

fn strip_default_port(authority: &str) -> &str {
    authority
        .strip_suffix(":443")
        .or_else(|| authority.strip_suffix(":80"))
        .unwrap_or(authority)
}

fn origin_matches_host(req: &ServiceRequest, config: &crate::config::Config) -> bool {
    let host_raw = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .or_else(|| {
            req.uri()
                .authority()
                .map(|a| a.as_str().trim())
                .filter(|h| !h.is_empty())
        });

    let peer_ip = req
        .peer_addr()
        .map(|addr| addr.ip().to_string())
        .unwrap_or_else(|| "127.0.0.1".to_string());

    let forwarded_host = if config.is_trusted_proxy(&peer_ip) {
        req.headers()
            .get("X-Forwarded-Host")
            .and_then(|v| v.to_str().ok())
            .and_then(|raw| raw.split(',').next())
            .map(str::trim)
            .filter(|h| !h.is_empty() && !h.contains('\r') && !h.contains('\n'))
    } else {
        None
    };

    let candidate_url = req
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .or_else(|| {
            req.headers()
                .get(header::REFERER)
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|v| !v.is_empty())
        });

    let Some(origin_or_ref) = candidate_url else {
        // Non-browser clients omit Origin/Referer; browsers always attach Origin on CSRF vectors.
        return true;
    };

    if host_raw.is_none() && forwarded_host.is_none() {
        return false;
    }

    if origin_or_ref.eq_ignore_ascii_case("null") {
        return false;
    }

    let Some(origin_authority) = extract_authority_from_url(origin_or_ref) else {
        return false;
    };

    let matches_target = |target: &str| {
        origin_authority.eq_ignore_ascii_case(target)
            || strip_default_port(origin_authority)
                .eq_ignore_ascii_case(strip_default_port(target))
    };

    host_raw.is_some_and(matches_target) || forwarded_host.is_some_and(matches_target)
}

fn extract_token_with_source(req: &ServiceRequest) -> Option<(String, TokenSource)> {
    if let Some(auth_hdr) = req.headers().get(header::AUTHORIZATION) {
        if let Ok(raw) = auth_hdr.to_str() {
            let trimmed = raw.trim();
            if let Some(prefix) = trimmed.get(..7) {
                if prefix.eq_ignore_ascii_case("bearer ") {
                    if let Some(tok) = trimmed.get(7..) {
                        let tok = tok.trim();
                        if !tok.is_empty() {
                            return Some((tok.to_string(), TokenSource::Header));
                        }
                    }
                }
            }
        }
    }

    if let Some(session_hdr) = req.headers().get("X-FP-Session") {
        if let Ok(raw) = session_hdr.to_str() {
            let tok = raw.trim();
            if !tok.is_empty() {
                return Some((tok.to_string(), TokenSource::Header));
            }
        }
    }

    if let Some(cookie) = req.cookie(SESSION_COOKIE_NAME) {
        let tok = cookie.value().trim();
        if !tok.is_empty() {
            return Some((tok.to_string(), TokenSource::Cookie));
        }
    }

    None
}

/// Extracts bearer / header / cookie token from an incoming HTTP request.
/// Query-string tokens are intentionally unsupported to keep secrets out of URL logs.
#[must_use]
pub fn extract_token_from_request(req: &ServiceRequest) -> Option<String> {
    extract_token_with_source(req).map(|(tok, _)| tok)
}

fn unauthorized_response<B>(
    req: ServiceRequest,
    message: &str,
) -> ServiceResponse<EitherBody<B>> {
    let mut resp = HttpResponse::Unauthorized().json(UnauthorizedBody {
        success: false,
        authenticated: false,
        expired: true,
        status: 401,
        error: message,
        request_id: crate::error::next_request_id(),
    });
    let path = req.path().to_string();
    let is_https = req.app_data::<web::Data<AppState>>().is_some_and(|st| {
        st.config.secure_cookie
            || crate::auth::rate_limit::request_is_https(req.request(), &st.config)
    });
    attach_security_headers_with_context(resp.headers_mut(), &path, is_https);
    req.into_response(resp).map_into_right_body()
}

fn forbidden_response<B>(
    req: ServiceRequest,
    message: &str,
) -> ServiceResponse<EitherBody<B>> {
    let mut resp = HttpResponse::Forbidden().json(ForbiddenBody {
        success: false,
        status: 403,
        error: message,
        request_id: crate::error::next_request_id(),
    });
    let path = req.path().to_string();
    let is_https = req.app_data::<web::Data<AppState>>().is_some_and(|st| {
        st.config.secure_cookie
            || crate::auth::rate_limit::request_is_https(req.request(), &st.config)
    });
    attach_security_headers_with_context(resp.headers_mut(), &path, is_https);
    req.into_response(resp).map_into_right_body()
}

/// Middleware enforcing authentication, cookie-auth CSRF Origin defense, security headers,
/// and non-blocking SQLite session lookup across the entire `/api` scope
/// except `GET /api/health` and `POST /api/auth/login`.
pub async fn require_auth<B>(
    req: ServiceRequest,
    next: Next<B>,
) -> Result<ServiceResponse<EitherBody<B>>, actix_web::Error>
where
    B: MessageBody,
{
    let req_path = req.path().to_string();
    let is_https = req.app_data::<web::Data<AppState>>().is_some_and(|st| {
        st.config.secure_cookie
            || crate::auth::rate_limit::request_is_https(req.request(), &st.config)
    });

    if is_public_api_route(req.method(), &req_path) {
        let mut res = next.call(req).await?;
        attach_security_headers_with_context(res.headers_mut(), &req_path, is_https);
        return Ok(res.map_into_left_body());
    }

    let Some(state) = req.app_data::<web::Data<AppState>>().cloned() else {
        let mut resp = HttpResponse::InternalServerError().json(UnauthorizedBody {
            success: false,
            authenticated: false,
            expired: false,
            status: 500,
            error: "application state unavailable",
            request_id: crate::error::next_request_id(),
        });
        attach_security_headers_with_context(resp.headers_mut(), &req_path, is_https);
        return Ok(req.into_response(resp).map_into_right_body());
    };

    let Some((token, source)) = extract_token_with_source(&req) else {
        return Ok(unauthorized_response(req, "Authentication token is required"));
    };

    // Defense-in-depth CSRF guard for cookie-authenticated mutations
    if source == TokenSource::Cookie
        && is_state_changing_method(req.method())
        && !origin_matches_host(&req, &state.config)
    {
        return Ok(forbidden_response(
            req,
            "Cross-origin state-changing request rejected for cookie session",
        ));
    }

    let provided_csrf = req
        .headers()
        .get("X-CSRF-Token")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let is_cookie_mutation = source == TokenSource::Cookie && is_state_changing_method(req.method());

    let verify_result = web::block(move || state.auth_store.verify_session(&token)).await;

    match verify_result {
        Ok(Ok(Some(record))) => {
            if is_cookie_mutation
                && (record.csrf_token.is_empty()
                    || provided_csrf.is_empty()
                    || !crate::auth::password::constant_time_eq(
                        provided_csrf.as_bytes(),
                        record.csrf_token.as_bytes(),
                    ))
            {
                return Ok(forbidden_response(
                    req,
                    "CSRF token missing or invalid for cookie session",
                ));
            }
            req.extensions_mut().insert(AuthenticatedUser {
                username: record.username,
                csrf_token: record.csrf_token,
            });
            let mut res = next.call(req).await?;
            attach_security_headers_with_context(res.headers_mut(), &req_path, is_https);
            Ok(res.map_into_left_body())
        }
        Ok(Ok(None)) => Ok(unauthorized_response(
            req,
            "Session token is invalid or has expired",
        )),
        Ok(Err(_)) | Err(_) => {
            let mut resp = HttpResponse::InternalServerError().json(UnauthorizedBody {
                success: false,
                authenticated: false,
                expired: false,
                status: 500,
                error: "session verification error",
                request_id: crate::error::next_request_id(),
            });
            attach_security_headers_with_context(resp.headers_mut(), &req_path, is_https);
            Ok(req.into_response(resp).map_into_right_body())
        }
    }
}
