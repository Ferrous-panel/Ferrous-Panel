use crate::api::contract::WebFileNode;
use crate::config::Config;
use crate::error::PanelError;
use crate::modules::ModuleStore;
use crate::system::cmd::AllowedBinary;
use crate::system::paths::SafePath;
use crate::system::validate::OctalMode;
use crate::webserver::{atomic_write_file, CommandExecutor};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::net::IpAddr;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

const MAX_LIST_NODES: usize = 5000;
const MAX_READ_CONTENT_BYTES: u64 = 2 * 1024 * 1024;
const MAX_DOWNLOAD_FILE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_UPLOAD_ENTRIES: usize = 512;
const MAX_RAW_UPLOAD_BYTES: usize = 64 * 1024 * 1024;
const FILE_CMD_TIMEOUT: Duration = Duration::from_secs(45);

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadedZipEntry {
    pub relative_path: String,
    #[serde(default)]
    pub is_dir: bool,
    #[serde(default)]
    pub size_bytes: u64,
    #[serde(default)]
    pub content: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadZipRequest {
    pub archive_name: String,
    #[serde(default = "default_root_slash")]
    pub parent_dir: String,
    #[serde(default)]
    pub archive_size_bytes: u64,
    #[serde(default)]
    pub extract_immediately: bool,
    #[serde(default)]
    pub entries: Vec<UploadedZipEntry>,
}

fn default_root_slash() -> String {
    "/".to_string()
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ZipOperationResponse {
    pub files: Vec<WebFileNode>,
    pub extracted_count: usize,
    pub archive_name: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompressResponse {
    pub files: Vec<WebFileNode>,
    pub archive_name: String,
    pub compressed_bytes: u64,
}

fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

pub fn decode_file_id_relative(hex_id: &str) -> Result<String, PanelError> {
    decode_hex_path(hex_id)
}

fn decode_hex_path(hex_id: &str) -> Result<String, PanelError> {
    let clean = hex_id.trim();
    if clean.is_empty() || !clean.len().is_multiple_of(2) || clean.len() > 2048 {
        return Err(PanelError::Validation("invalid file identifier".to_string()));
    }
    let mut bytes = Vec::with_capacity(clean.len() / 2);
    let raw = clean.as_bytes();
    for pair in raw.as_chunks::<2>().0 {
        let s = std::str::from_utf8(pair)
            .map_err(|_| PanelError::Validation("invalid file identifier encoding".to_string()))?;
        let val = u8::from_str_radix(s, 16)
            .map_err(|_| PanelError::Validation("invalid hex character in file id".to_string()))?;
        bytes.push(val);
    }
    let rel = String::from_utf8(bytes)
        .map_err(|_| PanelError::Validation("file identifier is not valid UTF-8".to_string()))?;
    if rel.contains('\0') {
        return Err(PanelError::Forbidden(
            "NUL byte in file identifier is forbidden".to_string(),
        ));
    }
    Ok(rel)
}

#[must_use]
pub fn file_id_for_relative(rel_without_leading_slash: &str) -> String {
    let clean = rel_without_leading_slash.trim_start_matches('/');
    if clean.is_empty() {
        encode_hex(b".")
    } else {
        encode_hex(clean.as_bytes())
    }
}

fn validate_single_filename(raw: &str) -> Result<String, PanelError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err(PanelError::Validation(
            "file or directory name must be 1..=128 characters".to_string(),
        ));
    }
    if trimmed == "." || trimmed == ".." {
        return Err(PanelError::Forbidden(
            "relative dot directory names '.' and '..' are forbidden".to_string(),
        ));
    }
    if trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
        || trimmed.contains("..")
    {
        return Err(PanelError::Forbidden(
            "filename contains forbidden path separator or traversal sequence".to_string(),
        ));
    }
    Ok(trimmed.to_string())
}

fn validate_archive_relative_entry(raw: &str) -> Result<String, PanelError> {
    if raw.contains('\0') || raw.contains('\\') {
        return Err(PanelError::Forbidden(
            "archive entry contains forbidden backslash or NUL byte".to_string(),
        ));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(PanelError::Validation("empty archive entry path".to_string()));
    }
    if trimmed.starts_with('/') {
        return Err(PanelError::Forbidden(format!(
            "zip-slip rejected: absolute entry path '{trimmed}'"
        )));
    }
    if trimmed.len() >= 2 && trimmed.as_bytes()[1] == b':' {
        return Err(PanelError::Forbidden(format!(
            "zip-slip rejected: drive prefix in entry '{trimmed}'"
        )));
    }
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(PanelError::Forbidden(format!(
                    "zip-slip rejected: unsafe path component in '{trimmed}'"
                )));
            }
        }
    }
    Ok(trimmed.to_string())
}

fn format_symbolic_perms(is_dir: bool, is_symlink: bool, mode: u32) -> String {
    let mut s = String::with_capacity(10);
    s.push(if is_symlink {
        'l'
    } else if is_dir {
        'd'
    } else {
        '-'
    });
    for shift in [6, 3, 0] {
        let bits = (mode >> shift) & 0o7;
        s.push(if (bits & 0o4) != 0 { 'r' } else { '-' });
        s.push(if (bits & 0o2) != 0 { 'w' } else { '-' });
        s.push(if (bits & 0o1) != 0 { 'x' } else { '-' });
    }
    s
}

fn resolve_app_root(
    app_id: &str,
    store: &ModuleStore,
    config: &Config,
) -> Result<SafePath, PanelError> {
    let app = store
        .get_app(app_id)?
        .ok_or_else(|| PanelError::NotFound(format!("application '{app_id}' not found")))?;
    let safe = SafePath::under_root(&config.wwwroot, &app.working_dir)?;
    std::fs::create_dir_all(safe.as_path())?;
    Ok(safe)
}

fn normalize_virtual_dir(raw: &str) -> Result<String, PanelError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "/" {
        return Ok(String::new());
    }
    let clean = trimmed.trim_start_matches('/').trim_end_matches('/');
    if clean.contains('\0') || clean.contains('\\') {
        return Err(PanelError::Forbidden(
            "forbidden character in directory path".to_string(),
        ));
    }
    for comp in Path::new(clean).components() {
        if !matches!(comp, Component::Normal(_)) {
            return Err(PanelError::Forbidden(
                "path traversal in directory parameter is forbidden".to_string(),
            ));
        }
    }
    Ok(clean.to_string())
}

fn resolve_under_app_root(app_root: &SafePath, virtual_rel: &str) -> Result<SafePath, PanelError> {
    let clean = virtual_rel.trim().trim_start_matches('/');
    if clean.is_empty() || clean == "." {
        return Ok(app_root.clone());
    }
    SafePath::under_root(app_root.as_path(), clean)
}

/// Resolves an entry inside `app_root` WITHOUT following the leaf if the leaf itself is a symlink
/// (so symlinks created by `bun`/`npm`/frameworks inside `app_root` can be inspected and unlinked safely).
fn resolve_leaf_allowing_symlink(
    app_root: &SafePath,
    virtual_rel: &str,
) -> Result<PathBuf, PanelError> {
    let clean = virtual_rel.trim().trim_start_matches('/').trim_end_matches('/');
    if clean.is_empty() || clean == "." {
        return Ok(app_root.as_path().to_path_buf());
    }
    if clean.contains('\0') || clean.contains('\\') {
        return Err(PanelError::Forbidden(
            "forbidden character in file path".to_string(),
        ));
    }
    for comp in Path::new(clean).components() {
        if !matches!(comp, Component::Normal(_)) {
            return Err(PanelError::Forbidden(
                "path traversal in file identifier is forbidden".to_string(),
            ));
        }
    }
    let (parent_rel, leaf_name) = match clean.rsplit_once('/') {
        Some((p, l)) => (p, l),
        None => ("", clean),
    };
    let safe_parent = resolve_under_app_root(app_root, parent_rel)?;
    let leaf = validate_single_filename(leaf_name)?;
    Ok(safe_parent.as_path().join(leaf))
}

fn build_web_file_node(
    app_id: &str,
    canon_root: &Path,
    path: &Path,
    meta: &std::fs::Metadata,
    include_content: bool,
) -> Option<WebFileNode> {
    let rel_path = path.strip_prefix(canon_root).ok()?;
    let rel_str = rel_path
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/");
    if rel_str.is_empty() {
        return None;
    }
    let is_symlink = meta.file_type().is_symlink();
    let is_dir = !is_symlink && meta.is_dir();
    let name = path.file_name()?.to_string_lossy().to_string();
    let parent_dir = match rel_str.rsplit_once('/') {
        Some((parent, _)) => format!("/{parent}"),
        None => "/".to_string(),
    };
    let mode = meta.permissions().mode() & 0o777;
    let permissions = format!("{mode:04o}");
    let symbolic_perms = format_symbolic_perms(is_dir, is_symlink, mode);
    let owner = format!("{}:{}", meta.uid(), meta.gid());
    let modified_at = meta
        .modified()
        .ok()
        .map(|st| DateTime::<Utc>::from(st).to_rfc3339())
        .unwrap_or_else(|| Utc::now().to_rfc3339());
    let content = if include_content && !is_dir && !is_symlink && meta.len() <= MAX_READ_CONTENT_BYTES
    {
        std::fs::read(path)
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
    } else {
        None
    };
    Some(WebFileNode {
        id: file_id_for_relative(&rel_str),
        app_id: app_id.to_string(),
        name,
        path: format!("/{rel_str}"),
        parent_dir,
        node_type: if is_dir {
            "directory".to_string()
        } else {
            "file".to_string()
        },
        size_bytes: if is_symlink { 0 } else { meta.len() },
        permissions,
        symbolic_perms,
        owner,
        modified_at,
        content,
    })
}

fn is_heavy_vendor_dir(name: &str) -> bool {
    matches!(
        name,
        "node_modules" | ".git" | "target" | "vendor" | ".next" | ".nuxt" | ".svelte-kit"
    )
}

/// Lists direct children of `dir_opt` when `Some(...)` (fast, zero 2000-node truncation even when
/// `node_modules` has 50,000 files), or the full bounded tree when `None` (backwards-compatible).
pub fn list_files_in_dir(
    app_id: &str,
    dir_opt: Option<&str>,
    store: &ModuleStore,
    config: &Config,
) -> Result<Vec<WebFileNode>, PanelError> {
    if let Some(raw_dir) = dir_opt {
        let app_root = resolve_app_root(app_id, store, config)?;
        let canon_root = std::fs::canonicalize(app_root.as_path())?;
        let clean_dir = normalize_virtual_dir(raw_dir)?;
        let target_dir = resolve_under_app_root(&app_root, &clean_dir)?;
        if !target_dir.as_path().is_dir() {
            return Ok(Vec::new());
        }
        let canon_target = std::fs::canonicalize(target_dir.as_path())?;
        let mut nodes = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&canon_target) {
            for entry in rd.flatten() {
                let p = entry.path();
                let Ok(meta) = std::fs::symlink_metadata(&p) else {
                    continue;
                };
                if let Some(node) = build_web_file_node(app_id, &canon_root, &p, &meta, false) {
                    nodes.push(node);
                }
            }
        }
        nodes.sort_by(|a, b| {
            let a_dir = a.node_type == "directory";
            let b_dir = b.node_type == "directory";
            b_dir
                .cmp(&a_dir)
                .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
        });
        return Ok(nodes);
    }

    list_files(app_id, store, config)
}

pub fn get_file_node(
    app_id: &str,
    file_id: &str,
    store: &ModuleStore,
    config: &Config,
) -> Result<WebFileNode, PanelError> {
    let app_root = resolve_app_root(app_id, store, config)?;
    let canon_root = std::fs::canonicalize(app_root.as_path())?;
    let rel = decode_hex_path(file_id)?;
    let target = resolve_under_app_root(&app_root, &rel)?;
    let canon_target = std::fs::canonicalize(target.as_path())
        .map_err(|_| PanelError::NotFound("file not found".to_string()))?;
    let meta = std::fs::symlink_metadata(&canon_target)
        .map_err(|_| PanelError::NotFound("file not found".to_string()))?;
    build_web_file_node(app_id, &canon_root, &canon_target, &meta, true)
        .ok_or_else(|| PanelError::NotFound("file not found".to_string()))
}

pub fn list_files(
    app_id: &str,
    store: &ModuleStore,
    config: &Config,
) -> Result<Vec<WebFileNode>, PanelError> {
    let app_root = resolve_app_root(app_id, store, config)?;
    let canon_root = std::fs::canonicalize(app_root.as_path())?;

    let mut nodes = Vec::new();
    let mut queue: VecDeque<PathBuf> = VecDeque::new();
    queue.push_back(canon_root.clone());

    while let Some(dir_path) = queue.pop_front() {
        let Ok(rd) = std::fs::read_dir(&dir_path) else {
            continue;
        };
        let mut normal_subdirs = Vec::new();
        let mut heavy_subdirs = Vec::new();
        for entry in rd.flatten() {
            if nodes.len() >= MAX_LIST_NODES {
                break;
            }
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            let is_symlink = meta.file_type().is_symlink();
            let is_dir = !is_symlink && meta.is_dir();
            if is_dir {
                let dir_name = entry.file_name().to_string_lossy().to_string();
                if is_heavy_vendor_dir(&dir_name) {
                    heavy_subdirs.push(path.clone());
                } else {
                    normal_subdirs.push(path.clone());
                }
            }
            if let Some(node) = build_web_file_node(app_id, &canon_root, &path, &meta, true) {
                nodes.push(node);
            }
        }
        for sub in normal_subdirs {
            queue.push_back(sub);
        }
        for sub in heavy_subdirs {
            queue.push_back(sub);
        }
    }

    Ok(nodes)
}

fn open_confined_root(app_root: &SafePath) -> Result<cap_std::fs::Dir, PanelError> {
    cap_std::fs::Dir::open_ambient_dir(app_root.as_path(), cap_std::ambient_authority())
        .map_err(|e| PanelError::Forbidden(format!("cannot open confined root directory handle: {e}")))
}

fn rel_subpath<'a>(app_root: &SafePath, target: &'a Path) -> Result<&'a Path, PanelError> {
    let rel = target.strip_prefix(app_root.as_path()).map_err(|_| {
        PanelError::Forbidden("resolved path is outside application root boundary".to_string())
    })?;
    Ok(if rel.as_os_str().is_empty() {
        Path::new(".")
    } else {
        rel
    })
}

fn write_confined_atomic(
    root_dir: &cap_std::fs::Dir,
    rel_path: &Path,
    bytes: &[u8],
    mode: u32,
) -> Result<(), PanelError> {
    use std::io::Write as _;

    if let Some(parent) = rel_path.parent() {
        if !parent.as_os_str().is_empty() && parent != Path::new(".") {
            root_dir.create_dir_all(parent)?;
        }
    }
    let parent_rel = rel_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = rel_path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| PanelError::Validation("target path is missing a valid filename".to_string()))?;
    let tmp_name = format!(".{file_name}.fp-tmp-{}", std::process::id());
    let tmp_rel = if parent_rel == Path::new(".") {
        PathBuf::from(&tmp_name)
    } else {
        parent_rel.join(&tmp_name)
    };
    let mut opts = cap_std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    let mut file = root_dir.open_with(&tmp_rel, &opts)?;
    if let Err(e) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = root_dir.remove_file(&tmp_rel);
        return Err(PanelError::Io(e));
    }
    drop(file);
    let perms = cap_std::fs::Permissions::from_std(std::fs::Permissions::from_mode(mode));
    if let Err(e) = root_dir.set_permissions(&tmp_rel, perms) {
        let _ = root_dir.remove_file(&tmp_rel);
        return Err(PanelError::Io(e));
    }
    if let Err(e) = root_dir.rename(&tmp_rel, root_dir, rel_path) {
        let _ = root_dir.remove_file(&tmp_rel);
        return Err(PanelError::Io(e));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn create_node(
    app_id: &str,
    name: &str,
    parent_dir: &str,
    node_type: &str,
    permissions: Option<&str>,
    content: Option<&str>,
    store: &ModuleStore,
    config: &Config,
) -> Result<Vec<WebFileNode>, PanelError> {
    let app_root = resolve_app_root(app_id, store, config)?;
    let root_dir = open_confined_root(&app_root)?;
    let clean_name = validate_single_filename(name)?;
    let clean_parent = normalize_virtual_dir(parent_dir)?;
    let rel = if clean_parent.is_empty() {
        clean_name
    } else {
        format!("{clean_parent}/{clean_name}")
    };
    let target = resolve_under_app_root(&app_root, &rel)?;
    let target_rel = rel_subpath(&app_root, target.as_path())?;
    let default_mode = if node_type == "directory" {
        "0755"
    } else {
        "0644"
    };
    let mode = OctalMode::parse(permissions.unwrap_or(default_mode))?;

    match node_type {
        "directory" => {
            root_dir.create_dir_all(target_rel)?;
            let perms =
                cap_std::fs::Permissions::from_std(std::fs::Permissions::from_mode(mode.mode()));
            root_dir.set_permissions(target_rel, perms)?;
            try_chown_www_data(target.as_path());
        }
        "file" => {
            write_confined_atomic(
                &root_dir,
                target_rel,
                content.unwrap_or("").as_bytes(),
                mode.mode(),
            )?;
            try_chown_www_data(target.as_path());
        }
        other => {
            return Err(PanelError::Validation(format!(
                "invalid node type '{other}'; expected 'file' or 'directory'"
            )));
        }
    }

    list_files(app_id, store, config)
}

fn resolve_www_data_ids() -> Option<(u32, u32)> {
    static IDS: std::sync::OnceLock<Option<(u32, u32)>> = std::sync::OnceLock::new();
    *IDS.get_or_init(|| {
        let passwd = std::fs::read_to_string("/etc/passwd").ok()?;
        for line in passwd.lines() {
            if let Some(rest) = line.strip_prefix("www-data:") {
                let mut parts = rest.split(':');
                let _pw = parts.next()?;
                let uid = parts.next()?.trim().parse::<u32>().ok()?;
                let gid = parts.next()?.trim().parse::<u32>().ok()?;
                return Some((uid, gid));
            }
        }
        None
    })
}

fn try_chown_www_data(path: &Path) {
    #[cfg(unix)]
    if let Some((uid, gid)) = resolve_www_data_ids() {
        let _ = std::os::unix::fs::chown(path, Some(uid), Some(gid));
    }
}

pub fn update_file(
    app_id: &str,
    file_id: &str,
    content: &str,
    permissions: Option<&str>,
    store: &ModuleStore,
    config: &Config,
) -> Result<Vec<WebFileNode>, PanelError> {
    let app_root = resolve_app_root(app_id, store, config)?;
    let root_dir = open_confined_root(&app_root)?;
    let rel = decode_hex_path(file_id)?;
    let target = resolve_under_app_root(&app_root, &rel)?;
    let target_rel = rel_subpath(&app_root, target.as_path())?;

    let meta = root_dir
        .symlink_metadata(target_rel)
        .map_err(|_| PanelError::NotFound("file does not exist".to_string()))?;
    if meta.file_type().is_symlink() {
        return Err(PanelError::Forbidden(
            "editing symbolic links is forbidden".to_string(),
        ));
    }
    if !meta.is_file() {
        return Err(PanelError::Validation(
            "target path is a directory, not a regular file".to_string(),
        ));
    }

    let existing_mode = std::fs::symlink_metadata(target.as_path())
        .map(|m| m.permissions().mode() & 0o777)
        .unwrap_or(0o644);
    let mode = match permissions {
        Some(p) if !p.trim().is_empty() => OctalMode::parse(p)?.mode(),
        _ => existing_mode,
    };

    write_confined_atomic(&root_dir, target_rel, content.as_bytes(), mode)?;
    try_chown_www_data(target.as_path());
    list_files(app_id, store, config)
}

pub fn rename_node(
    app_id: &str,
    file_id: &str,
    new_name: &str,
    store: &ModuleStore,
    config: &Config,
) -> Result<Vec<WebFileNode>, PanelError> {
    let app_root = resolve_app_root(app_id, store, config)?;
    let root_dir = open_confined_root(&app_root)?;
    let rel = decode_hex_path(file_id)?;
    let src = resolve_under_app_root(&app_root, &rel)?;
    if src.as_path() == app_root.as_path() {
        return Err(PanelError::Forbidden(
            "cannot rename web root directory itself".to_string(),
        ));
    }
    let src_rel = rel_subpath(&app_root, src.as_path())?;
    if root_dir.symlink_metadata(src_rel).is_err() {
        return Err(PanelError::NotFound("source file or directory not found".to_string()));
    }

    let clean_new = validate_single_filename(new_name)?;
    let dst_rel = match rel.rsplit_once('/') {
        Some((parent, _)) => format!("{parent}/{clean_new}"),
        None => clean_new,
    };
    let dst = resolve_under_app_root(&app_root, &dst_rel)?;
    let dst_sub = rel_subpath(&app_root, dst.as_path())?;
    root_dir.rename(src_rel, &root_dir, dst_sub)?;
    list_files(app_id, store, config)
}

/// Safely removes a file, symlink, or directory tree inside `app_root` without following symlinks,
/// granting owner write/execute bits first so read-only `.git/objects/pack/*` (`0444`) or build outputs
/// never block deletion, and verifying that the entry is truly gone from disk afterward.
pub(crate) fn force_remove_entry(target: &Path) -> Result<(), PanelError> {
    let meta = std::fs::symlink_metadata(target)
        .map_err(|_| PanelError::NotFound("target path not found".to_string()))?;
    if meta.file_type().is_symlink() {
        std::fs::remove_file(target)?;
    } else if meta.is_dir() {
        let mut stack = vec![target.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755));
            if let Ok(rd) = std::fs::read_dir(&dir) {
                for entry in rd.flatten() {
                    let p = entry.path();
                    if let Ok(m) = std::fs::symlink_metadata(&p) {
                        if m.file_type().is_symlink() {
                            continue;
                        }
                        if m.is_dir() {
                            stack.push(p);
                        } else {
                            let _ =
                                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644));
                        }
                    }
                }
            }
        }
        std::fs::remove_dir_all(target)?;
    } else {
        if let Some(parent) = target.parent() {
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o755));
        }
        let _ = std::fs::set_permissions(target, std::fs::Permissions::from_mode(0o644));
        std::fs::remove_file(target)?;
    }

    if std::fs::symlink_metadata(target).is_ok() {
        return Err(PanelError::Internal(format!(
            "filesystem entry '{}' still exists after removal",
            target
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("unknown")
        )));
    }
    Ok(())
}

pub fn delete_node(
    app_id: &str,
    file_id: &str,
    store: &ModuleStore,
    config: &Config,
) -> Result<Vec<WebFileNode>, PanelError> {
    let app_root = resolve_app_root(app_id, store, config)?;
    let canon_root = std::fs::canonicalize(app_root.as_path())?;
    let rel = decode_hex_path(file_id)?;
    let target = resolve_leaf_allowing_symlink(&app_root, &rel)?;
    if target == canon_root || target == app_root.as_path() {
        return Err(PanelError::Forbidden(
            "deleting website root directory via file manager is forbidden".to_string(),
        ));
    }
    force_remove_entry(&target)?;
    list_files(app_id, store, config)
}

pub fn delete_nodes_batch(
    app_id: &str,
    file_ids: &[String],
    dir_opt: Option<&str>,
    store: &ModuleStore,
    config: &Config,
) -> Result<(Vec<String>, Vec<WebFileNode>), PanelError> {
    if file_ids.is_empty() {
        return Err(PanelError::Validation(
            "at least one fileId is required".to_string(),
        ));
    }
    if file_ids.len() > 1000 {
        return Err(PanelError::Validation(
            "cannot batch-delete more than 1000 entries at once".to_string(),
        ));
    }
    let app_root = resolve_app_root(app_id, store, config)?;
    let canon_root = std::fs::canonicalize(app_root.as_path())?;
    let mut deleted_rels = Vec::with_capacity(file_ids.len());

    for fid in file_ids {
        let rel = decode_hex_path(fid)?;
        let target = resolve_leaf_allowing_symlink(&app_root, &rel)?;
        if target == canon_root || target == app_root.as_path() {
            return Err(PanelError::Forbidden(
                "deleting website root directory via file manager is forbidden".to_string(),
            ));
        }
        if std::fs::symlink_metadata(&target).is_ok() {
            force_remove_entry(&target)?;
            deleted_rels.push(rel);
        }
    }

    let nodes = list_files_in_dir(app_id, dir_opt, store, config)?;
    Ok((deleted_rels, nodes))
}

/// Wipes ALL files, subdirectories, hidden `.git` metadata, and build outputs inside `app_root`
/// while preserving the website root directory itself (`0755`).
pub fn clear_all_files(
    app_id: &str,
    store: &ModuleStore,
    config: &Config,
) -> Result<Vec<WebFileNode>, PanelError> {
    let app_root = resolve_app_root(app_id, store, config)?;
    let canon_root = std::fs::canonicalize(app_root.as_path())?;
    if let Ok(rd) = std::fs::read_dir(&canon_root) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p != canon_root {
                force_remove_entry(&p)?;
            }
        }
    }
    let _ = std::fs::set_permissions(&canon_root, std::fs::Permissions::from_mode(0o755));
    Ok(Vec::new())
}

pub fn batch_chmod(
    app_id: &str,
    store: &ModuleStore,
    config: &Config,
) -> Result<Vec<WebFileNode>, PanelError> {
    let app_root = resolve_app_root(app_id, store, config)?;
    let canon_root = std::fs::canonicalize(app_root.as_path())?;
    let mut stack = vec![canon_root];
    let mut count = 0usize;

    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            count += 1;
            if count > MAX_LIST_NODES {
                break;
            }
            let p = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&p) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755))?;
                stack.push(p);
            } else if meta.is_file() {
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644))?;
            }
        }
    }

    list_files(app_id, store, config)
}

/// Reads raw bytes of a single regular file inside `app_root` (`SafePath`) for direct download or inline preview.
pub fn download_file_bytes(
    app_id: &str,
    file_id: &str,
    store: &ModuleStore,
    config: &Config,
) -> Result<(String, Vec<u8>), PanelError> {
    let app_root = resolve_app_root(app_id, store, config)?;
    let root_dir = open_confined_root(&app_root)?;
    let rel = decode_hex_path(file_id)?;
    let leaf = resolve_leaf_allowing_symlink(&app_root, &rel)?;
    let leaf_meta = std::fs::symlink_metadata(&leaf)
        .map_err(|_| PanelError::NotFound("file does not exist".to_string()))?;
    if leaf_meta.file_type().is_symlink() {
        return Err(PanelError::Forbidden(
            "downloading symbolic links directly is forbidden".to_string(),
        ));
    }
    let target = resolve_under_app_root(&app_root, &rel)?;
    let target_rel = rel_subpath(&app_root, target.as_path())?;
    let meta = root_dir
        .symlink_metadata(target_rel)
        .map_err(|_| PanelError::NotFound("file does not exist".to_string()))?;
    if meta.file_type().is_symlink() {
        return Err(PanelError::Forbidden(
            "downloading symbolic links directly is forbidden".to_string(),
        ));
    }
    if !meta.is_file() {
        return Err(PanelError::Validation(
            "target path is a directory; compress to .zip first to download".to_string(),
        ));
    }
    if meta.len() > MAX_DOWNLOAD_FILE_BYTES {
        return Err(PanelError::Validation(format!(
            "file exceeds maximum download size of {} MiB",
            MAX_DOWNLOAD_FILE_BYTES / (1024 * 1024)
        )));
    }
    let file_name = target
        .as_path()
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("download.bin")
        .to_string();
    let bytes = root_dir.read(target_rel)?;
    Ok((file_name, bytes))
}

/// Applies an explicit octal permission mode (`0600`..`0777`) to a single file or directory
/// (optionally recursively for directories, skipping symlinks).
pub fn chmod_node(
    app_id: &str,
    file_id: &str,
    permissions_raw: &str,
    recursive: bool,
    dir_opt: Option<&str>,
    store: &ModuleStore,
    config: &Config,
) -> Result<Vec<WebFileNode>, PanelError> {
    let app_root = resolve_app_root(app_id, store, config)?;
    let root_dir = open_confined_root(&app_root)?;
    let rel = decode_hex_path(file_id)?;
    let mode = OctalMode::parse(permissions_raw)?.mode();

    let leaf = resolve_leaf_allowing_symlink(&app_root, &rel)?;
    let leaf_meta = std::fs::symlink_metadata(&leaf)
        .map_err(|_| PanelError::NotFound("target entry does not exist".to_string()))?;
    if leaf_meta.file_type().is_symlink() {
        return Err(PanelError::Forbidden(
            "changing permissions on symbolic links is forbidden".to_string(),
        ));
    }
    let target = resolve_under_app_root(&app_root, &rel)?;
    let target_rel = rel_subpath(&app_root, target.as_path())?;
    let meta = root_dir
        .symlink_metadata(target_rel)
        .map_err(|_| PanelError::NotFound("target entry does not exist".to_string()))?;
    if meta.file_type().is_symlink() {
        return Err(PanelError::Forbidden(
            "changing permissions on symbolic links is forbidden".to_string(),
        ));
    }
    let perms = cap_std::fs::Permissions::from_std(std::fs::Permissions::from_mode(mode));
    root_dir.set_permissions(target_rel, perms)?;

    if recursive && meta.is_dir() {
        let mut stack = vec![target_rel.to_path_buf()];
        let mut count = 0usize;
        while let Some(d_rel) = stack.pop() {
            let Ok(rd) = root_dir.read_dir(&d_rel) else {
                continue;
            };
            for entry in rd.flatten() {
                count += 1;
                if count > MAX_LIST_NODES {
                    break;
                }
                let name = entry.file_name();
                let child_rel = if d_rel == Path::new(".") {
                    PathBuf::from(&name)
                } else {
                    d_rel.join(&name)
                };
                let Ok(m) = root_dir.symlink_metadata(&child_rel) else {
                    continue;
                };
                if m.file_type().is_symlink() {
                    continue;
                }
                let child_perms =
                    cap_std::fs::Permissions::from_std(std::fs::Permissions::from_mode(mode));
                root_dir.set_permissions(&child_rel, child_perms)?;
                if m.is_dir() {
                    stack.push(child_rel);
                }
            }
        }
    }

    list_files_in_dir(app_id, dir_opt, store, config)
}

fn copy_entry_recursive_no_symlinks(
    src: &Path,
    dst: &Path,
    budget: &mut usize,
) -> Result<(), PanelError> {
    if *budget == 0 {
        return Err(PanelError::Validation(format!(
            "copy exceeded maximum node limit ({MAX_LIST_NODES})"
        )));
    }
    *budget -= 1;

    let meta = std::fs::symlink_metadata(src)?;
    if meta.file_type().is_symlink() {
        return Ok(());
    }
    if meta.is_dir() {
        let dir_mode = (meta.permissions().mode() & 0o777).max(0o700);
        std::fs::create_dir_all(dst)?;
        std::fs::set_permissions(dst, std::fs::Permissions::from_mode(dir_mode))?;
        for entry in std::fs::read_dir(src)? {
            let entry = entry?;
            let child_src = entry.path();
            let child_dst = dst.join(entry.file_name());
            copy_entry_recursive_no_symlinks(&child_src, &child_dst, budget)?;
        }
    } else if meta.is_file() {
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(src, dst)?;
        let file_mode = meta.permissions().mode() & 0o777;
        std::fs::set_permissions(dst, std::fs::Permissions::from_mode(file_mode))?;
    }
    Ok(())
}

fn unique_duplicate_filename(dest_dir: &Path, original_name: &str) -> Result<String, PanelError> {
    let (stem, ext) = match original_name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !e.is_empty() => (s, format!(".{e}")),
        _ => (original_name, String::new()),
    };
    for idx in 1..=200u32 {
        let suffix = if idx == 1 {
            "-copy".to_string()
        } else {
            format!("-copy-{idx}")
        };
        let candidate = format!("{stem}{suffix}{ext}");
        if candidate.len() <= 128 && std::fs::symlink_metadata(dest_dir.join(&candidate)).is_err() {
            return validate_single_filename(&candidate);
        }
    }
    Err(PanelError::Conflict(
        "too many duplicate copies exist in target directory".to_string(),
    ))
}

/// Copies (or duplicates) or moves one or more files/directories into `target_dir` inside `SafePath`.
pub fn transfer_nodes(
    app_id: &str,
    file_ids: &[String],
    target_dir: &str,
    is_move: bool,
    current_dir: Option<&str>,
    store: &ModuleStore,
    config: &Config,
) -> Result<(Vec<String>, Vec<WebFileNode>), PanelError> {
    if file_ids.is_empty() {
        return Err(PanelError::Validation(
            "at least one fileId is required".to_string(),
        ));
    }
    if file_ids.len() > 500 {
        return Err(PanelError::Validation(
            "cannot transfer more than 500 entries at once".to_string(),
        ));
    }
    let app_root = resolve_app_root(app_id, store, config)?;
    let canon_root = std::fs::canonicalize(app_root.as_path())?;
    let clean_target_dir = normalize_virtual_dir(target_dir)?;
    let dest_dir_safe = resolve_under_app_root(&app_root, &clean_target_dir)?;
    std::fs::create_dir_all(dest_dir_safe.as_path())?;
    let canon_dest_dir = std::fs::canonicalize(dest_dir_safe.as_path())?;
    if !canon_dest_dir.starts_with(&canon_root) {
        return Err(PanelError::Forbidden(
            "target directory escapes website root".to_string(),
        ));
    }

    let mut affected_rels = Vec::with_capacity(file_ids.len() * 2);
    let mut budget = MAX_LIST_NODES;

    for fid in file_ids {
        let src_rel = decode_hex_path(fid)?;
        let src_leaf = resolve_leaf_allowing_symlink(&app_root, &src_rel)?;
        let leaf_meta = std::fs::symlink_metadata(&src_leaf)
            .map_err(|_| PanelError::NotFound(format!("source '{src_rel}' not found")))?;
        if leaf_meta.file_type().is_symlink() {
            return Err(PanelError::Forbidden(
                "copying or moving symbolic links is forbidden".to_string(),
            ));
        }
        let src_safe = resolve_under_app_root(&app_root, &src_rel)?;
        let src_path = src_safe.as_path();
        if src_path == canon_root || src_path == app_root.as_path() {
            return Err(PanelError::Forbidden(
                "cannot copy or move website root directory itself".to_string(),
            ));
        }
        let meta = std::fs::symlink_metadata(src_path)
            .map_err(|_| PanelError::NotFound(format!("source '{src_rel}' not found")))?;
        let base_name = src_path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| PanelError::Validation("invalid source filename".to_string()))?;
        let clean_name = validate_single_filename(base_name)?;

        let same_parent = src_path.parent().map(|p| p == canon_dest_dir).unwrap_or(false);
        if is_move && same_parent {
            continue;
        }
        let final_name = if !is_move && same_parent {
            unique_duplicate_filename(&canon_dest_dir, &clean_name)?
        } else {
            clean_name
        };

        let dst_rel = if clean_target_dir.is_empty() {
            final_name
        } else {
            format!("{clean_target_dir}/{final_name}")
        };
        let dst_safe = resolve_under_app_root(&app_root, &dst_rel)?;
        let dst_path = dst_safe.as_path();

        if meta.is_dir() && (dst_path == src_path || dst_path.starts_with(src_path)) {
            return Err(PanelError::Validation(
                "cannot copy or move a directory into itself".to_string(),
            ));
        }
        if std::fs::symlink_metadata(dst_path).is_ok() {
            return Err(PanelError::Conflict(format!(
                "destination '{dst_rel}' already exists"
            )));
        }

        if is_move {
            if std::fs::rename(src_path, dst_path).is_err() {
                copy_entry_recursive_no_symlinks(src_path, dst_path, &mut budget)?;
                force_remove_entry(src_path)?;
            }
            affected_rels.push(src_rel);
            affected_rels.push(dst_rel);
        } else {
            copy_entry_recursive_no_symlinks(src_path, dst_path, &mut budget)?;
            affected_rels.push(dst_rel);
        }
    }

    let nodes = list_files_in_dir(app_id, current_dir, store, config)?;
    Ok((affected_rels, nodes))
}

/// Atomically writes raw uploaded bytes (up to 64 MiB) inside the application's `SafePath` web root.
pub fn upload_raw_file(
    app_id: &str,
    parent_dir: &str,
    file_name: &str,
    bytes: &[u8],
    store: &ModuleStore,
    config: &Config,
) -> Result<Vec<WebFileNode>, PanelError> {
    if bytes.len() > MAX_RAW_UPLOAD_BYTES {
        return Err(PanelError::Validation(format!(
            "uploaded file exceeds maximum size of {} MiB",
            MAX_RAW_UPLOAD_BYTES / (1024 * 1024)
        )));
    }
    let app_root = resolve_app_root(app_id, store, config)?;
    let clean_parent = normalize_virtual_dir(parent_dir)?;
    let clean_name = validate_single_filename(file_name)?;
    let rel = if clean_parent.is_empty() {
        clean_name
    } else {
        format!("{clean_parent}/{clean_name}")
    };
    let target = resolve_under_app_root(&app_root, &rel)?;
    if let Ok(meta) = std::fs::symlink_metadata(target.as_path()) {
        if meta.file_type().is_symlink() {
            return Err(PanelError::Forbidden(
                "overwriting a symbolic link via file upload is forbidden".to_string(),
            ));
        }
        if meta.is_dir() {
            return Err(PanelError::Conflict(
                "cannot overwrite an existing directory with an uploaded file".to_string(),
            ));
        }
    }
    atomic_write_file(target.as_path(), bytes, 0o644)?;
    try_chown_www_data(target.as_path());
    list_files(app_id, store, config)
}

pub async fn upload_zip(
    app_id: &str,
    req: UploadZipRequest,
    store: &ModuleStore,
    config: &Config,
    executor: &dyn CommandExecutor,
) -> Result<ZipOperationResponse, PanelError> {
    let app_root = resolve_app_root(app_id, store, config)?;
    let archive_name = validate_single_filename(&req.archive_name)?;
    let clean_parent = normalize_virtual_dir(&req.parent_dir)?;
    let parent_path = resolve_under_app_root(&app_root, &clean_parent)?;
    std::fs::create_dir_all(parent_path.as_path())?;

    if req.entries.len() > MAX_UPLOAD_ENTRIES {
        return Err(PanelError::Validation(format!(
            "archive contains more than {MAX_UPLOAD_ENTRIES} entries"
        )));
    }

    // Strict pre-flight anti-zip-slip validation BEFORE writing anything to disk.
    let mut validated_entries = Vec::with_capacity(req.entries.len());
    for entry in &req.entries {
        if entry.relative_path.trim().is_empty() {
            continue;
        }
        let rel = validate_archive_relative_entry(&entry.relative_path)?;
        let full_rel = if clean_parent.is_empty() {
            rel.clone()
        } else {
            format!("{clean_parent}/{rel}")
        };
        let resolved = resolve_under_app_root(&app_root, &full_rel)?;
        validated_entries.push((rel, resolved, entry.is_dir, entry.content.as_deref()));
    }

    let mut extracted_count = 0usize;
    if req.extract_immediately {
        for (_rel, resolved, is_dir, content) in &validated_entries {
            if *is_dir {
                std::fs::create_dir_all(resolved.as_path())?;
                std::fs::set_permissions(
                    resolved.as_path(),
                    std::fs::Permissions::from_mode(0o755),
                )?;
            } else {
                let bytes = content.unwrap_or("").as_bytes();
                atomic_write_file(resolved.as_path(), bytes, 0o644)?;
            }
            extracted_count += 1;
        }
    } else {
        // Pack staged files into a real `.zip` archive on disk using the `zip` CLI.
        if !executor.is_binary_available(AllowedBinary::Zip) {
            return Err(PanelError::Conflict(
                "zip binary is not installed; enable auto-extract or install zip".to_string(),
            ));
        }
        let staging_dir = std::env::temp_dir().join(format!(
            "ferrous-zip-stage-{}-{}",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&staging_dir)?;
        for (rel, _resolved, is_dir, content) in &validated_entries {
            let staged_target = SafePath::under_root(&staging_dir, rel)?;
            if *is_dir {
                std::fs::create_dir_all(staged_target.as_path())?;
            } else {
                atomic_write_file(staged_target.as_path(), content.unwrap_or("").as_bytes(), 0o644)?;
            }
        }
        let dest_rel = if clean_parent.is_empty() {
            archive_name.clone()
        } else {
            format!("{clean_parent}/{archive_name}")
        };
        let dest_archive = resolve_under_app_root(&app_root, &dest_rel)?;
        let dest_str = dest_archive.as_path().display().to_string();
        let out = executor
            .run_with_env(
                AllowedBinary::Zip,
                &["-r", "-q", &dest_str, "."],
                &[],
                Some(&staging_dir),
                FILE_CMD_TIMEOUT,
            )
            .await;
        let _ = std::fs::remove_dir_all(&staging_dir);
        let res = out?;
        if !res.success {
            return Err(PanelError::CommandFailed {
                binary: "zip",
                exit_code: res.exit_code,
                stderr: res.stderr,
            });
        }
    }

    let files = list_files(app_id, store, config)?;
    Ok(ZipOperationResponse {
        files,
        extracted_count,
        archive_name,
    })
}

const MAX_ARCHIVE_ENTRIES: usize = 4096;
const MAX_ARCHIVE_UNCOMPRESSED_BYTES: u64 = 512 * 1024 * 1024;
const MAX_ARCHIVE_RATIO: u64 = 100;

fn enforce_archive_bounds(
    count: usize,
    total_uncompressed: u64,
    compressed_bytes: Option<u64>,
) -> Result<(), PanelError> {
    if count > MAX_ARCHIVE_ENTRIES {
        return Err(PanelError::Forbidden(format!(
            "archive contains too many entries ({count} > max {MAX_ARCHIVE_ENTRIES})"
        )));
    }
    if total_uncompressed > MAX_ARCHIVE_UNCOMPRESSED_BYTES {
        return Err(PanelError::Forbidden(format!(
            "archive uncompressed size ({total_uncompressed} bytes) exceeds 512 MiB limit"
        )));
    }
    if let Some(comp) = compressed_bytes {
        let floor = comp.max(1024 * 1024);
        if total_uncompressed > floor.saturating_mul(MAX_ARCHIVE_RATIO) {
            return Err(PanelError::Forbidden(format!(
                "suspected decompression bomb: ratio exceeds {MAX_ARCHIVE_RATIO}:1"
            )));
        }
    }
    Ok(())
}

/// Validates `tar -tf` (exact entry names, preserving spaces) together with `tar -tvf`
/// (verbose listing used exclusively to detect forbidden entry types: symlinks, hardlinks,
/// device nodes, FIFOs, and sockets) and enforces decompression bomb size/entry bounds.
pub fn validate_tar_listings(names_stdout: &str, verbose_stdout: &str) -> Result<usize, PanelError> {
    let mut total_uncompressed = 0u64;
    for line in verbose_stdout.lines() {
        let trimmed = line.trim_start();
        if trimmed.is_empty() {
            continue;
        }
        let first = trimmed.chars().next().unwrap_or('-');
        if matches!(first, 'l' | 'h' | 'b' | 'c' | 'p' | 's') {
            return Err(PanelError::Forbidden(format!(
                "archive contains forbidden symlink/hardlink/special entry: {trimmed}"
            )));
        }
        if let Some(size_tok) = trimmed.split_whitespace().nth(2) {
            if let Ok(sz) = size_tok.parse::<u64>() {
                total_uncompressed = total_uncompressed.saturating_add(sz);
            }
        }
    }

    let mut count = 0usize;
    for raw_line in names_stdout.lines() {
        let entry = raw_line.trim_end_matches('\r');
        if entry.trim().is_empty() {
            continue;
        }
        let _ = validate_archive_relative_entry(entry)?;
        count += 1;
    }
    enforce_archive_bounds(count, total_uncompressed, None)?;
    Ok(count)
}

/// Validates `unzip -Z` (zipinfo permissions and sizes) together with
/// `unzip -Z1` (exact entry names, preserving spaces) and enforces decompression bomb limits.
pub fn validate_zip_listings(zipinfo_stdout: &str, names_stdout: &str) -> Result<usize, PanelError> {
    let mut total_uncompressed = 0u64;
    for line in zipinfo_stdout.lines() {
        let trimmed = line.trim_start();
        if trimmed.is_empty()
            || trimmed.starts_with("Archive:")
            || trimmed.starts_with("Zip file size:")
            || trimmed.ends_with("uncompressed")
        {
            continue;
        }
        let cols: Vec<&str> = trimmed.split_whitespace().collect();
        if let Some(mode_token) = cols.first() {
            if mode_token.len() == 10 {
                let first = mode_token.chars().next().unwrap_or('-');
                if matches!(first, 'l' | 'b' | 'c' | 'p' | 's') {
                    return Err(PanelError::Forbidden(format!(
                        "zip archive contains forbidden symlink or special entry: {trimmed}"
                    )));
                }
            }
        }
        if let Some(size_tok) = cols.get(3) {
            if let Ok(sz) = size_tok.parse::<u64>() {
                total_uncompressed = total_uncompressed.saturating_add(sz);
            }
        }
    }

    let mut count = 0usize;
    for raw_line in names_stdout.lines() {
        let entry = raw_line.trim_end_matches('\r');
        if entry.trim().is_empty() {
            continue;
        }
        let _ = validate_archive_relative_entry(entry)?;
        count += 1;
    }
    enforce_archive_bounds(count, total_uncompressed, None)?;
    Ok(count)
}

pub(crate) fn verify_tree_contains_no_symlinks(root: &Path) -> Result<(), PanelError> {
    let root_dir = cap_std::fs::Dir::open_ambient_dir(root, cap_std::ambient_authority())
        .map_err(|e| PanelError::Forbidden(format!("cannot open staged tree handle: {e}")))?;
    let mut stack: Vec<(cap_std::fs::Dir, String)> = vec![(root_dir, String::new())];
    let mut total_bytes = 0u64;
    let mut total_entries = 0usize;
    while let Some((dir, prefix)) = stack.pop() {
        for entry in dir.entries()? {
            let entry = entry?;
            let name_os = entry.file_name();
            let name = name_os.to_string_lossy();
            let rel_label = if prefix.is_empty() {
                name.to_string()
            } else {
                format!("{prefix}/{name}")
            };
            let ft = entry.file_type()?;
            if ft.is_symlink() {
                return Err(PanelError::Forbidden(format!(
                    "extracted archive contained forbidden symbolic link '{rel_label}'"
                )));
            }
            total_entries += 1;
            if total_entries > MAX_ARCHIVE_ENTRIES {
                return Err(PanelError::Forbidden(format!(
                    "extracted archive exceeded maximum entry limit ({MAX_ARCHIVE_ENTRIES})"
                )));
            }
            if ft.is_dir() {
                let sub = dir.open_dir(&name_os)?;
                stack.push((sub, rel_label));
            } else if ft.is_file() {
                let meta = entry.metadata()?;
                total_bytes = total_bytes.saturating_add(meta.len());
                if total_bytes > MAX_ARCHIVE_UNCOMPRESSED_BYTES {
                    return Err(PanelError::Forbidden(
                        "extracted archive size exceeded 512 MiB limit".to_string(),
                    ));
                }
            } else {
                return Err(PanelError::Forbidden(format!(
                    "extracted archive contained unsupported non-regular entry '{rel_label}'"
                )));
            }
        }
    }
    Ok(())
}

pub(crate) fn move_staged_tree(staging_dir: &Path, target_dir: &Path) -> Result<(), PanelError> {
    let mut stack = vec![(staging_dir.to_path_buf(), target_dir.to_path_buf())];
    while let Some((src_dir, dst_dir)) = stack.pop() {
        std::fs::create_dir_all(&dst_dir)?;
        for entry in std::fs::read_dir(&src_dir)? {
            let entry = entry?;
            let src_path = entry.path();
            let dst_path = dst_dir.join(entry.file_name());
            let meta = std::fs::symlink_metadata(&src_path)?;
            if meta.file_type().is_symlink() {
                return Err(PanelError::Forbidden(
                    "symbolic link rejected during staged extraction".to_string(),
                ));
            }
            if meta.is_dir() {
                if let Ok(dst_meta) = std::fs::symlink_metadata(&dst_path) {
                    if dst_meta.file_type().is_symlink() {
                        return Err(PanelError::Forbidden(
                            "refusing to extract into existing symbolic link".to_string(),
                        ));
                    }
                    if !dst_meta.is_dir() {
                        std::fs::remove_file(&dst_path)?;
                    }
                }
                stack.push((src_path, dst_path));
            } else {
                if let Ok(dst_meta) = std::fs::symlink_metadata(&dst_path) {
                    if dst_meta.file_type().is_symlink() {
                        return Err(PanelError::Forbidden(
                            "refusing to overwrite existing symbolic link".to_string(),
                        ));
                    }
                    if dst_meta.is_dir() {
                        std::fs::remove_dir_all(&dst_path)?;
                    }
                }
                std::fs::rename(&src_path, &dst_path)?;
            }
        }
    }
    Ok(())
}

pub(crate) async fn extract_archive_file_to_dir(
    archive_path: &Path,
    archive_name: &str,
    target_dir: &Path,
    executor: &dyn CommandExecutor,
) -> Result<usize, PanelError> {
    let archive_meta = std::fs::symlink_metadata(archive_path)
        .map_err(|_| PanelError::NotFound("archive file not found".to_string()))?;
    if !archive_meta.is_file() {
        return Err(PanelError::NotFound("archive file not found".to_string()));
    }
    let compressed_len = archive_meta.len();
    std::fs::create_dir_all(target_dir)?;

    let arch_str = archive_path.display().to_string();
    let lower = archive_name.to_ascii_lowercase();

    let staging_dir = target_dir.join(format!(
        ".ferrous-extract-stage-{}-{}",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    std::fs::create_dir_all(&staging_dir)?;
    let _ = std::fs::set_permissions(&staging_dir, std::fs::Permissions::from_mode(0o700));
    let staging_str = staging_dir.display().to_string();

    let extracted_count = if lower.ends_with(".zip") {
        if !executor.is_binary_available(AllowedBinary::Unzip) {
            let _ = std::fs::remove_dir_all(&staging_dir);
            return Err(PanelError::Conflict(
                "unzip binary is not installed on this host".to_string(),
            ));
        }
        let zipinfo = match executor
            .run(AllowedBinary::Unzip, &["-Z", &arch_str], FILE_CMD_TIMEOUT)
            .await
        {
            Ok(out) if out.success => out,
            Ok(out) => {
                let _ = std::fs::remove_dir_all(&staging_dir);
                return Err(PanelError::CommandFailed {
                    binary: "unzip",
                    exit_code: out.exit_code,
                    stderr: out.stderr,
                });
            }
            Err(e) => {
                let _ = std::fs::remove_dir_all(&staging_dir);
                return Err(e);
            }
        };
        let names = match executor
            .run(AllowedBinary::Unzip, &["-Z1", &arch_str], FILE_CMD_TIMEOUT)
            .await
        {
            Ok(out) if out.success => out,
            Ok(out) => {
                let _ = std::fs::remove_dir_all(&staging_dir);
                return Err(PanelError::CommandFailed {
                    binary: "unzip",
                    exit_code: out.exit_code,
                    stderr: out.stderr,
                });
            }
            Err(e) => {
                let _ = std::fs::remove_dir_all(&staging_dir);
                return Err(e);
            }
        };
        let count = match validate_zip_listings(&zipinfo.stdout, &names.stdout) {
            Ok(c) => {
                let sum_uncomp: u64 = zipinfo
                    .stdout
                    .lines()
                    .filter_map(|l| l.split_whitespace().nth(3).and_then(|s| s.parse::<u64>().ok()))
                    .sum();
                if let Err(e) = enforce_archive_bounds(c, sum_uncomp, Some(compressed_len)) {
                    let _ = std::fs::remove_dir_all(&staging_dir);
                    return Err(e);
                }
                c
            }
            Err(e) => {
                let _ = std::fs::remove_dir_all(&staging_dir);
                return Err(e);
            }
        };

        let unpack = executor
            .run(
                AllowedBinary::Unzip,
                &["-o", "-q", &arch_str, "-d", &staging_str],
                FILE_CMD_TIMEOUT,
            )
            .await;
        match unpack {
            Ok(r) if r.success => {}
            Ok(r) => {
                let _ = std::fs::remove_dir_all(&staging_dir);
                return Err(PanelError::CommandFailed {
                    binary: "unzip",
                    exit_code: r.exit_code,
                    stderr: r.stderr,
                });
            }
            Err(e) => {
                let _ = std::fs::remove_dir_all(&staging_dir);
                return Err(e);
            }
        }
        count
    } else if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") || lower.ends_with(".tar.zst") {
        if !executor.is_binary_available(AllowedBinary::Tar) {
            let _ = std::fs::remove_dir_all(&staging_dir);
            return Err(PanelError::Conflict(
                "tar binary is not installed on this host".to_string(),
            ));
        }
        let comp_flag = if lower.ends_with(".tar.zst") {
            "--zstd"
        } else {
            "-z"
        };
        let names_out = match executor
            .run(
                AllowedBinary::Tar,
                &[comp_flag, "-tf", &arch_str],
                FILE_CMD_TIMEOUT,
            )
            .await
        {
            Ok(out) if out.success => out,
            Ok(out) => {
                let _ = std::fs::remove_dir_all(&staging_dir);
                return Err(PanelError::CommandFailed {
                    binary: "tar",
                    exit_code: out.exit_code,
                    stderr: out.stderr,
                });
            }
            Err(e) => {
                let _ = std::fs::remove_dir_all(&staging_dir);
                return Err(e);
            }
        };
        let verbose_out = match executor
            .run(
                AllowedBinary::Tar,
                &[comp_flag, "-tvf", &arch_str],
                FILE_CMD_TIMEOUT,
            )
            .await
        {
            Ok(out) if out.success => out,
            Ok(out) => {
                let _ = std::fs::remove_dir_all(&staging_dir);
                return Err(PanelError::CommandFailed {
                    binary: "tar",
                    exit_code: out.exit_code,
                    stderr: out.stderr,
                });
            }
            Err(e) => {
                let _ = std::fs::remove_dir_all(&staging_dir);
                return Err(e);
            }
        };
        let count = match validate_tar_listings(&names_out.stdout, &verbose_out.stdout) {
            Ok(c) => {
                let sum_uncomp: u64 = verbose_out
                    .stdout
                    .lines()
                    .filter_map(|l| l.split_whitespace().nth(2).and_then(|s| s.parse::<u64>().ok()))
                    .sum();
                if let Err(e) = enforce_archive_bounds(c, sum_uncomp, Some(compressed_len)) {
                    let _ = std::fs::remove_dir_all(&staging_dir);
                    return Err(e);
                }
                c
            }
            Err(e) => {
                let _ = std::fs::remove_dir_all(&staging_dir);
                return Err(e);
            }
        };

        let unpack_args = [
            comp_flag,
            "--no-same-owner",
            "--no-same-permissions",
            "-xf",
            &arch_str,
            "-C",
            &staging_str,
        ];
        match executor
            .run(AllowedBinary::Tar, &unpack_args, FILE_CMD_TIMEOUT)
            .await
        {
            Ok(r) if r.success => {}
            Ok(r) => {
                let _ = std::fs::remove_dir_all(&staging_dir);
                return Err(PanelError::CommandFailed {
                    binary: "tar",
                    exit_code: r.exit_code,
                    stderr: r.stderr,
                });
            }
            Err(e) => {
                let _ = std::fs::remove_dir_all(&staging_dir);
                return Err(e);
            }
        }
        count
    } else {
        let _ = std::fs::remove_dir_all(&staging_dir);
        return Err(PanelError::Validation(
            "unsupported archive format; allowed: .zip, .tar.gz, .tgz, .tar.zst".to_string(),
        ));
    };

    if let Err(e) = verify_tree_contains_no_symlinks(&staging_dir) {
        let _ = std::fs::remove_dir_all(&staging_dir);
        return Err(e);
    }
    let move_res = move_staged_tree(&staging_dir, target_dir);
    let _ = std::fs::remove_dir_all(&staging_dir);
    move_res?;
    Ok(extracted_count)
}

pub async fn extract_archive(
    app_id: &str,
    file_id: &str,
    target_dir_raw: &str,
    store: &ModuleStore,
    config: &Config,
    executor: &dyn CommandExecutor,
) -> Result<ZipOperationResponse, PanelError> {
    let app_root = resolve_app_root(app_id, store, config)?;
    let rel = decode_hex_path(file_id)?;
    let archive_path = resolve_under_app_root(&app_root, &rel)?;
    let archive_name = archive_path
        .as_path()
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("archive")
        .to_string();

    let clean_target = normalize_virtual_dir(target_dir_raw)?;
    let target_dir = resolve_under_app_root(&app_root, &clean_target)?;
    let extracted_count = extract_archive_file_to_dir(
        archive_path.as_path(),
        &archive_name,
        target_dir.as_path(),
        executor,
    )
    .await?;

    let files = list_files(app_id, store, config)?;
    Ok(ZipOperationResponse {
        files,
        extracted_count,
        archive_name,
    })
}

pub async fn compress_dir(
    app_id: &str,
    source_dir_raw: &str,
    archive_name_raw: &str,
    store: &ModuleStore,
    config: &Config,
    executor: &dyn CommandExecutor,
) -> Result<CompressResponse, PanelError> {
    if !executor.is_binary_available(AllowedBinary::Zip) {
        return Err(PanelError::Conflict(
            "zip binary is not installed on this host".to_string(),
        ));
    }
    let app_root = resolve_app_root(app_id, store, config)?;
    let clean_source = normalize_virtual_dir(source_dir_raw)?;
    let source_path = resolve_under_app_root(&app_root, &clean_source)?;
    if !source_path.as_path().is_dir() {
        return Err(PanelError::NotFound("source directory does not exist".to_string()));
    }

    let archive_name = validate_single_filename(archive_name_raw)?;
    if !archive_name.to_ascii_lowercase().ends_with(".zip") {
        return Err(PanelError::Validation(
            "archiveName must end with .zip".to_string(),
        ));
    }

    let dest_rel = if clean_source.is_empty() {
        archive_name.clone()
    } else {
        format!("{clean_source}/{archive_name}")
    };
    let dest_archive = resolve_under_app_root(&app_root, &dest_rel)?;
    let dest_str = dest_archive.as_path().display().to_string();

    let out = executor
        .run_with_env(
            AllowedBinary::Zip,
            &["-r", "-q", &dest_str, "."],
            &[],
            Some(source_path.as_path()),
            FILE_CMD_TIMEOUT,
        )
        .await?;
    if !out.success {
        return Err(PanelError::CommandFailed {
            binary: "zip",
            exit_code: out.exit_code,
            stderr: out.stderr,
        });
    }

    let compressed_bytes = std::fs::metadata(dest_archive.as_path())
        .map(|m| m.len())
        .unwrap_or(0);
    let files = list_files(app_id, store, config)?;
    Ok(CompressResponse {
        files,
        archive_name,
        compressed_bytes,
    })
}

/// Returns `true` if `ip` belongs to any loopback, private, link-local, CGNAT,
/// cloud metadata, benchmarking, unspecified, multicast, reserved, or IPv4-mapped non-public range.
#[must_use]
pub fn is_forbidden_ssrf_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, c, d] = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_multicast()
                || v4.is_broadcast()
                || a == 0 // 0.0.0.0/8
                || (a == 100 && (b & 0xc0) == 64) // 100.64.0.0/10 (CGNAT)
                || (a == 169 && b == 254 && c == 169 && d == 254) // cloud metadata
                || (a == 192 && b == 0 && c == 0) // 192.0.0.0/24
                || (a == 198 && (b == 18 || b == 19)) // 198.18.0.0/15
                || a >= 240 // 240.0.0.0/4 reserved
        }
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_forbidden_ssrf_ip(IpAddr::V4(mapped));
            }
            if let Some(compat) = v6.to_ipv4() {
                return is_forbidden_ssrf_ip(IpAddr::V4(compat));
            }
            let seg0 = v6.segments()[0];
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (seg0 & 0xfe00) == 0xfc00 // fc00::/7 ULA
                || (seg0 & 0xffc0) == 0xfe80 // fe80::/10 link-local
                || (seg0 & 0xffc0) == 0xfec0 // fec0::/10 deprecated site-local
        }
    }
}

fn is_numeric_ip_label(label: &str) -> bool {
    if label.is_empty() {
        return false;
    }
    if let Some(hex) = label
        .strip_prefix("0x")
        .or_else(|| label.strip_prefix("0X"))
    {
        return !hex.is_empty() && hex.chars().all(|c| c.is_ascii_hexdigit());
    }
    label.chars().all(|c| c.is_ascii_digit())
}

/// Rejects obfuscated numeric IP encodings (decimal integer `2130706433`, hex `0x7f.1`,
/// octal `0177.0.0.1`, shorthand `127.1`) that bypass naive `IpAddr::parse`.
fn is_obfuscated_numeric_host(host: &str) -> bool {
    let trimmed = host.trim_end_matches('.');
    if trimmed.is_empty() {
        return true;
    }
    let labels: Vec<&str> = trimmed.split('.').collect();
    if labels.iter().all(|l| is_numeric_ip_label(l)) {
        // Only standard 4-label dotted-decimal without leading zeros or hex is allowed as an IP literal.
        if labels.len() != 4 {
            return true;
        }
        for label in &labels {
            if label.starts_with("0x")
                || label.starts_with("0X")
                || (label.len() > 1 && label.starts_with('0'))
            {
                return true;
            }
        }
    }
    false
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedRemoteUrl {
    pub url: String,
    pub host: String,
    pub port: u16,
}

pub fn parse_and_validate_remote_url(raw: &str) -> Result<ValidatedRemoteUrl, PanelError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 {
        return Err(PanelError::Validation(
            "URL must be 1..=2048 characters".to_string(),
        ));
    }
    if trimmed.contains('\0') || trimmed.chars().any(char::is_whitespace) {
        return Err(PanelError::Forbidden(
            "URL contains whitespace or NUL byte".to_string(),
        ));
    }
    let (default_port, after_scheme) = if let Some(rest) = trimmed.strip_prefix("https://") {
        (443u16, rest)
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        (80u16, rest)
    } else {
        return Err(PanelError::Validation(
            "only http:// and https:// URLs are allowed".to_string(),
        ));
    };

    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("");
    if authority.is_empty() {
        return Err(PanelError::Validation("URL is missing host".to_string()));
    }
    if authority.contains('@') {
        return Err(PanelError::Forbidden(
            "embedded credentials in remote URL are forbidden".to_string(),
        ));
    }
    let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
        let Some((ipv6_host, rest)) = stripped.split_once(']') else {
            return Err(PanelError::Validation("malformed IPv6 host in URL".to_string()));
        };
        let port = if let Some(port_str) = rest.strip_prefix(':') {
            port_str
                .parse::<u16>()
                .ok()
                .filter(|&p| p > 0)
                .ok_or_else(|| PanelError::Validation("invalid port in URL".to_string()))?
        } else if rest.is_empty() {
            default_port
        } else {
            return Err(PanelError::Validation("malformed IPv6 authority in URL".to_string()));
        };
        (ipv6_host, port)
    } else if let Some((h, port_str)) = authority.rsplit_once(':') {
        let port = port_str
            .parse::<u16>()
            .ok()
            .filter(|&p| p > 0)
            .ok_or_else(|| PanelError::Validation("invalid port in URL".to_string()))?;
        (h, port)
    } else {
        (authority, default_port)
    };

    let lower_host = host.to_ascii_lowercase();
    if lower_host.is_empty()
        || lower_host.starts_with('-')
        || lower_host == "localhost"
        || lower_host.ends_with(".localhost")
        || lower_host.ends_with(".local")
        || lower_host.ends_with(".internal")
        || lower_host == "metadata.google.internal"
    {
        return Err(PanelError::Forbidden(
            "downloading from loopback or internal hostnames is forbidden (SSRF guard)".to_string(),
        ));
    }
    if is_obfuscated_numeric_host(&lower_host) {
        return Err(PanelError::Forbidden(format!(
            "downloading from obfuscated decimal/hex/octal host '{host}' is forbidden (SSRF guard)"
        )));
    }
    if let Ok(ip) = lower_host.parse::<IpAddr>() {
        if is_forbidden_ssrf_ip(ip) {
            return Err(PanelError::Forbidden(format!(
                "downloading from non-public IP '{ip}' is forbidden (SSRF guard)"
            )));
        }
    }
    Ok(ValidatedRemoteUrl {
        url: trimmed.to_string(),
        host: lower_host,
        port,
    })
}

pub fn validate_remote_download_url(raw: &str) -> Result<String, PanelError> {
    Ok(parse_and_validate_remote_url(raw)?.url)
}

pub(crate) async fn resolve_verified_ssrf_pin(
    url_raw: &str,
) -> Result<(ValidatedRemoteUrl, String), PanelError> {
    let parsed = parse_and_validate_remote_url(url_raw)?;
    // Pre-resolve DNS and verify EVERY returned IP against SSRF ranges, then pin the verified IP
    // via `--resolve host:port:ip` to eliminate DNS rebinding windows.
    let resolved_addrs: Vec<std::net::SocketAddr> =
        tokio::net::lookup_host((parsed.host.as_str(), parsed.port))
            .await
            .map_err(|e| {
                PanelError::Validation(format!(
                    "DNS lookup failed for '{}': {e}",
                    parsed.host
                ))
            })?
            .collect();
    if resolved_addrs.is_empty() {
        return Err(PanelError::Forbidden(format!(
            "DNS lookup returned no addresses for '{}'",
            parsed.host
        )));
    }
    for addr in &resolved_addrs {
        if is_forbidden_ssrf_ip(addr.ip()) {
            return Err(PanelError::Forbidden(format!(
                "host '{}' resolved to forbidden non-public IP '{}' (SSRF guard)",
                parsed.host,
                addr.ip()
            )));
        }
    }
    let pinned_ip = resolved_addrs[0].ip();
    let resolve_pin = match pinned_ip {
        IpAddr::V4(v4) => format!("{}:{}:{v4}", parsed.host, parsed.port),
        IpAddr::V6(v6) => format!("{}:{}:[{v6}]", parsed.host, parsed.port),
    };
    Ok((parsed, resolve_pin))
}

pub async fn remote_download(
    app_id: &str,
    url_raw: &str,
    parent_dir: &str,
    file_name_raw: &str,
    store: &ModuleStore,
    config: &Config,
    executor: &dyn CommandExecutor,
) -> Result<Vec<WebFileNode>, PanelError> {
    if !executor.is_binary_available(AllowedBinary::Curl) {
        return Err(PanelError::Conflict(
            "curl binary is not installed on this host".to_string(),
        ));
    }
    let app_root = resolve_app_root(app_id, store, config)?;
    let clean_name = validate_single_filename(file_name_raw)?;
    let clean_parent = normalize_virtual_dir(parent_dir)?;
    let rel = if clean_parent.is_empty() {
        clean_name
    } else {
        format!("{clean_parent}/{clean_name}")
    };
    let dest = resolve_under_app_root(&app_root, &rel)?;
    let (parsed, resolve_pin) = resolve_verified_ssrf_pin(url_raw).await?;
    if let Some(p) = dest.as_path().parent() {
        std::fs::create_dir_all(p)?;
    }

    let dest_str = dest.as_path().display().to_string();
    let out = executor
        .run(
            AllowedBinary::Curl,
            &[
                "-fsS",
                "--max-redirs",
                "0",
                "--proto",
                "=http,https",
                "--proto-redir",
                "=http,https",
                "--resolve",
                &resolve_pin,
                "--max-filesize",
                "104857600",
                "-o",
                &dest_str,
                "--",
                &parsed.url,
            ],
            FILE_CMD_TIMEOUT,
        )
        .await?;
    if !out.success {
        return Err(PanelError::CommandFailed {
            binary: "curl",
            exit_code: out.exit_code,
            stderr: out.stderr,
        });
    }

    list_files(app_id, store, config)
}
