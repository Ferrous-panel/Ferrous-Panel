use crate::error::ServerError;
use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use std::collections::HashMap;
use std::fs::File;
use std::io::Read as _;
use std::path::Path;
use std::sync::{Arc, RwLock};

const MAX_PEM_FILE_BYTES: u64 = 512 * 1024;

fn read_bounded_pem_bytes(path: &Path, label: &str) -> Result<Vec<u8>, ServerError> {
    let file = File::open(path).map_err(|err| {
        ServerError::Tls(format!("cannot open {label} {}: {err}", path.display()))
    })?;
    let mut bytes = Vec::new();
    file.take(MAX_PEM_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| ServerError::Tls(format!("cannot read {label} {}: {err}", path.display())))?;
    if bytes.len() as u64 > MAX_PEM_FILE_BYTES {
        return Err(ServerError::Tls(format!(
            "{label} {} exceeds maximum size of {} bytes",
            path.display(),
            MAX_PEM_FILE_BYTES
        )));
    }
    Ok(bytes)
}

/// Loads and validates a PEM certificate chain + private key using `rustls` ring provider.
pub fn load_certified_key(
    cert_path: &Path,
    key_path: &Path,
) -> Result<Arc<CertifiedKey>, ServerError> {
    let cert_bytes = read_bounded_pem_bytes(cert_path, "certificate file")?;
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(&cert_bytes)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| {
            ServerError::Tls(format!(
                "invalid PEM certificate chain {}: {err}",
                cert_path.display()
            ))
        })?;
    if certs.is_empty() {
        return Err(ServerError::Tls(format!(
            "certificate file contains no certificates: {}",
            cert_path.display()
        )));
    }

    let key_bytes = read_bounded_pem_bytes(key_path, "private key file")?;
    let private_key: PrivateKeyDer<'static> =
        PrivateKeyDer::from_pem_slice(&key_bytes).map_err(|err| {
            ServerError::Tls(format!(
                "invalid PEM private key {}: {err}",
                key_path.display()
            ))
        })?;

    let provider = rustls::crypto::ring::default_provider();
    let signing_key = provider
        .key_provider
        .load_private_key(private_key)
        .map_err(|err| {
            ServerError::Tls(format!(
                "failed to load signing key {}: {err}",
                key_path.display()
            ))
        })?;

    let certified_key = CertifiedKey::new(certs, signing_key);
    certified_key.keys_match().map_err(|err| {
        ServerError::Tls(format!(
            "certificate {} does not match key {}: {err}",
            cert_path.display(),
            key_path.display()
        ))
    })?;

    Ok(Arc::new(certified_key))
}

/// Thread-safe dynamic SNI resolver updated atomically on SIGHUP hot reloads.
#[derive(Debug)]
pub struct DynamicSniResolver {
    certs: RwLock<HashMap<String, Arc<CertifiedKey>>>,
}

impl DynamicSniResolver {
    #[must_use]
    pub fn new(initial: HashMap<String, Arc<CertifiedKey>>) -> Self {
        Self {
            certs: RwLock::new(initial),
        }
    }

    pub fn swap(&self, next: HashMap<String, Arc<CertifiedKey>>) -> Result<(), ServerError> {
        let mut guard = self
            .certs
            .write()
            .map_err(|_| ServerError::Tls("SNI resolver write lock poisoned".to_string()))?;
        *guard = next;
        Ok(())
    }
}

impl ResolvesServerCert for DynamicSniResolver {
    fn resolve(&self, client_hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let guard = self.certs.read().ok()?;
        let Some(raw_sni) = client_hello.server_name() else {
            return guard.values().next().cloned();
        };
        let sni = raw_sni
            .trim()
            .trim_end_matches('.')
            .to_ascii_lowercase();
        if let Some(exact) = guard.get(&sni) {
            return Some(Arc::clone(exact));
        }
        if let Some(stripped) = sni.strip_prefix("www.") {
            if let Some(cert) = guard.get(stripped) {
                return Some(Arc::clone(cert));
            }
        } else {
            let with_www = format!("www.{sni}");
            if let Some(cert) = guard.get(&with_www) {
                return Some(Arc::clone(cert));
            }
        }
        if let Some((_, parent)) = sni.split_once('.') {
            if !parent.is_empty() {
                let wildcard = format!("*.{parent}");
                if let Some(cert) = guard.get(&wildcard) {
                    return Some(Arc::clone(cert));
                }
            }
        }
        guard.values().next().cloned()
    }
}

/// Builds `rustls::ServerConfig` with SNI resolution, ALPN (`h2`, `http/1.1`), and optional TLS 1.3-only mode.
pub fn build_tls_server_config_with_options(
    resolver: Arc<DynamicSniResolver>,
    tls13_only: bool,
) -> Result<Arc<rustls::ServerConfig>, ServerError> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let versions: &[&rustls::SupportedProtocolVersion] = if tls13_only {
        &[&rustls::version::TLS13]
    } else {
        &[&rustls::version::TLS13, &rustls::version::TLS12]
    };
    let mut cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(versions)
        .map_err(|err| ServerError::Tls(format!("TLS protocol version error: {err}")))?
        .with_no_client_auth()
        .with_cert_resolver(resolver);
    cfg.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(Arc::new(cfg))
}

/// Builds `rustls::ServerConfig` with SNI resolution and ALPN (`h2`, `http/1.1`).
pub fn build_tls_server_config(
    resolver: Arc<DynamicSniResolver>,
) -> Result<Arc<rustls::ServerConfig>, ServerError> {
    build_tls_server_config_with_options(resolver, false)
}
