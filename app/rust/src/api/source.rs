//! 远程书源 API(WebDAV / SFTP 会话与浏览)。

use super::book::{register_book, BookInfo, CropRect, DirEntry, PageImage};
use crate::cache;
use crate::document;
use crate::document::remote_folder::{AdapterFolderReader, RemoteFolderBook};
use crate::remote_scan::adapter::{
    RemoteCapabilities, RemoteProviderAdapter, RemoteScanError, ScanListingGuarantee,
};
use crate::remote_scan::model::{classify, normalize_path, RemoteEntry};
use crate::source::baidu::{self as baidu_source, BaiduClient};
use crate::source::cloud115::{self as cloud115_source, Cloud115Client, Cloud115WebClient};
use crate::source::mobile139::{self as mobile139_source, Mobile139Client};
use crate::source::quark::{self as quark_source, QuarkClient};
use crate::source::ftp::{FtpClient, FtpFile};
use crate::source::s3::{S3Client, S3File};
use crate::source::sftp::{self as sftp_source, SftpClient};
use crate::source::smb::SmbClient;
use crate::source::webdav::{self, DownloadProgress, WebDavClient, WebDavFile};
use anyhow::{anyhow, Result};
use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex, OnceLock};

static SESSIONS: OnceLock<Mutex<HashMap<u64, Arc<WebDavClient>>>> = OnceLock::new();
static SFTP_SESSIONS: OnceLock<Mutex<HashMap<u64, Arc<SftpClient>>>> = OnceLock::new();
static SMB_SESSIONS: OnceLock<Mutex<HashMap<u64, Arc<SmbClient>>>> = OnceLock::new();
static FTP_SESSIONS: OnceLock<Mutex<HashMap<u64, Arc<FtpClient>>>> = OnceLock::new();
static S3_SESSIONS: OnceLock<Mutex<HashMap<u64, Arc<S3Client>>>> = OnceLock::new();
static BAIDU_SESSIONS: OnceLock<Mutex<HashMap<u64, Arc<BaiduClient>>>> = OnceLock::new();
static CLOUD115_SESSIONS: OnceLock<Mutex<HashMap<u64, Arc<Cloud115Client>>>> = OnceLock::new();
static CLOUD115_COOKIE_SESSIONS: OnceLock<Mutex<HashMap<u64, Arc<Cloud115WebClient>>>> =
    OnceLock::new();
static QUARK_SESSIONS: OnceLock<Mutex<HashMap<u64, Arc<QuarkClient>>>> = OnceLock::new();
static MOBILE139_SESSIONS: OnceLock<Mutex<HashMap<u64, Arc<Mobile139Client>>>> = OnceLock::new();
static NEXT: OnceLock<Mutex<u64>> = OnceLock::new();

/// 正在进行的下载进度追踪表(session_id -> DownloadProgress)。
static DOWNLOADS: OnceLock<Mutex<HashMap<u64, Arc<DownloadProgress>>>> = OnceLock::new();
static SFTP_DOWNLOADS: OnceLock<Mutex<HashMap<u64, Arc<DownloadProgress>>>> = OnceLock::new();
static SMB_DOWNLOADS: OnceLock<Mutex<HashMap<u64, Arc<DownloadProgress>>>> = OnceLock::new();
static FTP_DOWNLOADS: OnceLock<Mutex<HashMap<u64, Arc<DownloadProgress>>>> = OnceLock::new();
static S3_DOWNLOADS: OnceLock<Mutex<HashMap<u64, Arc<DownloadProgress>>>> = OnceLock::new();
static BAIDU_DOWNLOADS: OnceLock<Mutex<HashMap<u64, Arc<DownloadProgress>>>> = OnceLock::new();
static CLOUD115_DOWNLOADS: OnceLock<Mutex<HashMap<u64, Arc<DownloadProgress>>>> = OnceLock::new();
static CLOUD115_COOKIE_DOWNLOADS: OnceLock<Mutex<HashMap<u64, Arc<DownloadProgress>>>> =
    OnceLock::new();
static QUARK_DOWNLOADS: OnceLock<Mutex<HashMap<u64, Arc<DownloadProgress>>>> = OnceLock::new();
static MOBILE139_DOWNLOADS: OnceLock<Mutex<HashMap<u64, Arc<DownloadProgress>>>> = OnceLock::new();

fn downloads() -> &'static Mutex<HashMap<u64, Arc<DownloadProgress>>> {
    DOWNLOADS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn sessions() -> &'static Mutex<HashMap<u64, Arc<WebDavClient>>> {
    SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn sftp_sessions() -> &'static Mutex<HashMap<u64, Arc<SftpClient>>> {
    SFTP_SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn smb_sessions() -> &'static Mutex<HashMap<u64, Arc<SmbClient>>> {
    SMB_SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn ftp_sessions() -> &'static Mutex<HashMap<u64, Arc<FtpClient>>> {
    FTP_SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn s3_sessions() -> &'static Mutex<HashMap<u64, Arc<S3Client>>> {
    S3_SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn ftp_downloads() -> &'static Mutex<HashMap<u64, Arc<DownloadProgress>>> {
    FTP_DOWNLOADS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn s3_downloads() -> &'static Mutex<HashMap<u64, Arc<DownloadProgress>>> {
    S3_DOWNLOADS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn sftp_downloads() -> &'static Mutex<HashMap<u64, Arc<DownloadProgress>>> {
    SFTP_DOWNLOADS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn smb_downloads() -> &'static Mutex<HashMap<u64, Arc<DownloadProgress>>> {
    SMB_DOWNLOADS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn baidu_sessions() -> &'static Mutex<HashMap<u64, Arc<BaiduClient>>> {
    BAIDU_SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn baidu_downloads() -> &'static Mutex<HashMap<u64, Arc<DownloadProgress>>> {
    BAIDU_DOWNLOADS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cloud115_sessions() -> &'static Mutex<HashMap<u64, Arc<Cloud115Client>>> {
    CLOUD115_SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cloud115_downloads() -> &'static Mutex<HashMap<u64, Arc<DownloadProgress>>> {
    CLOUD115_DOWNLOADS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cloud115_cookie_sessions() -> &'static Mutex<HashMap<u64, Arc<Cloud115WebClient>>> {
    CLOUD115_COOKIE_SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cloud115_cookie_downloads() -> &'static Mutex<HashMap<u64, Arc<DownloadProgress>>> {
    CLOUD115_COOKIE_DOWNLOADS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn quark_sessions() -> &'static Mutex<HashMap<u64, Arc<QuarkClient>>> {
    QUARK_SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn quark_downloads() -> &'static Mutex<HashMap<u64, Arc<DownloadProgress>>> {
    QUARK_DOWNLOADS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn mobile139_sessions() -> &'static Mutex<HashMap<u64, Arc<Mobile139Client>>> {
    MOBILE139_SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn mobile139_downloads() -> &'static Mutex<HashMap<u64, Arc<DownloadProgress>>> {
    MOBILE139_DOWNLOADS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn next_id() -> u64 {
    let m = NEXT.get_or_init(|| Mutex::new(0));
    let mut g = m.lock().unwrap();
    *g += 1;
    *g
}

pub(crate) fn get_session(id: u64) -> Result<Arc<WebDavClient>> {
    sessions()
        .lock()
        .unwrap()
        .get(&id)
        .map(Arc::clone)
        .ok_or_else(|| anyhow::anyhow!("无效的 WebDAV 会话: {id}"))
}

pub(crate) fn get_sftp_session(id: u64) -> Result<Arc<SftpClient>> {
    sftp_sessions()
        .lock()
        .unwrap()
        .get(&id)
        .map(Arc::clone)
        .ok_or_else(|| anyhow::anyhow!("无效的 SFTP 会话: {id}"))
}

pub(crate) fn get_smb_session(id: u64) -> Result<Arc<SmbClient>> {
    smb_sessions()
        .lock()
        .unwrap()
        .get(&id)
        .map(Arc::clone)
        .ok_or_else(|| anyhow::anyhow!("无效的 SMB 会话: {id}"))
}

pub(crate) fn get_ftp_session(id: u64) -> Result<Arc<FtpClient>> {
    ftp_sessions()
        .lock()
        .unwrap()
        .get(&id)
        .map(Arc::clone)
        .ok_or_else(|| anyhow::anyhow!("无效的 FTP 会话: {id}"))
}

pub(crate) fn get_s3_session(id: u64) -> Result<Arc<S3Client>> {
    s3_sessions()
        .lock()
        .unwrap()
        .get(&id)
        .map(Arc::clone)
        .ok_or_else(|| anyhow::anyhow!("无效的 S3 会话: {id}"))
}

pub(crate) fn get_baidu_session(id: u64) -> Result<Arc<BaiduClient>> {
    baidu_sessions()
        .lock()
        .unwrap()
        .get(&id)
        .map(Arc::clone)
        .ok_or_else(|| anyhow::anyhow!("无效的百度网盘会话: {id}"))
}

pub(crate) fn get_cloud115_session(id: u64) -> Result<Arc<Cloud115Client>> {
    cloud115_sessions()
        .lock()
        .unwrap()
        .get(&id)
        .map(Arc::clone)
        .ok_or_else(|| anyhow::anyhow!("无效的 115 网盘会话: {id}"))
}

pub(crate) fn get_quark_session(id: u64) -> Result<Arc<QuarkClient>> {
    quark_sessions()
        .lock()
        .unwrap()
        .get(&id)
        .map(Arc::clone)
        .ok_or_else(|| anyhow::anyhow!("无效的夸克网盘会话: {id}"))
}

pub(crate) fn get_mobile139_session(id: u64) -> Result<Arc<Mobile139Client>> {
    mobile139_sessions()
        .lock()
        .unwrap()
        .get(&id)
        .map(Arc::clone)
        .ok_or_else(|| anyhow::anyhow!("无效的移动云盘会话: {id}"))
}

/// 打开策略（全局设置传入）：auto=先下载失败转流式，download=强制整本，stream=直接流式。
#[derive(Clone, Copy, PartialEq)]
enum OpenStrategy {
    Auto,
    Download,
    Stream,
}

fn parse_strategy(s: &str) -> OpenStrategy {
    match s {
        "download" => OpenStrategy::Download,
        "stream" => OpenStrategy::Stream,
        _ => OpenStrategy::Auto,
    }
}

/// WebDAV 会话信息。
pub struct WebDavSession {
    pub id: u64,
    pub root: String,
    /// 服务器能力报告摘要(Dart 侧用于显示状态标记)。
    pub capability_label: String, // "local" | "webdav_range" | "webdav_norange"
}

/// 连接 WebDAV 服务器并自动探测能力,返回会话句柄与初始浏览路径。
pub async fn webdav_connect(
    url: String,
    username: String,
    password: String,
) -> Result<WebDavSession> {
    let (client, root, label) =
        tokio::task::spawn_blocking(move || -> Result<(WebDavClient, String, String)> {
            let (mut client, root) = WebDavClient::new(&url, &username, &password)?;
            client.check_and_probe(&root)?;
            let cap = &client.capability;
            let label = if cap.avg_rtt_ms < 20.0 {
                "local".to_string()
            } else if cap.range_supported {
                "webdav_range".to_string()
            } else {
                "webdav_norange".to_string()
            };
            Ok((client, root, label))
        })
        .await??;
    let id = next_id();
    sessions().lock().unwrap().insert(id, Arc::new(client));
    Ok(WebDavSession {
        id,
        root,
        capability_label: label,
    })
}

/// 断开 WebDAV 会话。在 blocking 线程销毁客户端,避免异步上下文 drop 其内部 runtime。
pub async fn webdav_disconnect(id: u64) {
    let client = sessions().lock().unwrap().remove(&id);
    if let Some(client) = client {
        let _ = tokio::task::spawn_blocking(move || drop(client)).await;
    }
}

/// 列出 WebDAV 目录内容(目录在前,自然排序)。
pub async fn webdav_list(session: u64, path: String) -> Result<Vec<DirEntry>> {
    let client = get_session(session)?;
    let entries = tokio::task::spawn_blocking(move || client.list(&path)).await??;
    Ok(entries
        .into_iter()
        .map(|e| DirEntry {
            name: e.name,
            path: e.path,
            is_dir: e.is_dir,
            size: e.size,
            mtime: e.mtime,
        })
        .collect())
}

/// 日志里只写文件名（不含完整路径），与 `pdf_diag` 的 `name=` 口径一致。
fn file_stem(path: &str) -> String {
    std::path::Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

/// 现场诊断：把"远端书打开到底走了哪条路"追加到 `<cache_root>/reader_diag.log`。
///
/// 为什么需要（2026-09-21 用户："mobi 加载十几秒，怀疑是不是已经转整本下载了"）：
/// 这几个分支只有 `tracing::info!/warn!`，而全仓**没有任何 `tracing_subscriber` 初始化**
/// ⇒ 这些行不落任何文件，"流式成功 / 回退整本下载"事后完全查不到。
/// 只记模式、字节数、耗时与文件名（不含完整路径），超过上限自动截断。
pub(crate) fn reader_diag(line: &str) {
    use std::io::Write;
    const READER_DIAG_MAX_BYTES: u64 = 1024 * 1024;
    let path = crate::cache::cache_root().join("reader_diag.log");
    if std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) > READER_DIAG_MAX_BYTES {
        let _ = std::fs::remove_file(&path);
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let _ = writeln!(file, "{now} {line}");
    }
}

/// Record allowlisted reader timings without accepting arbitrary diagnostic
/// text, paths, titles, URLs, or credentials from the UI.
pub fn log_reader_timing(
    stage: String,
    source_type: String,
    result: String,
    elapsed_ms: i64,
) -> Result<(), String> {
    let stage = match stage.as_str() {
        "connect" | "book_open" | "first_page" | "page_load" => stage,
        _ => return Err("invalid reader timing stage".to_string()),
    };
    let source_type = match source_type.as_str() {
        "local" | "smb" | "webdav" | "sftp" | "baidu" | "115" | "quark" | "139" => source_type,
        _ => return Err("invalid reader timing source".to_string()),
    };
    let result = match result.as_str() {
        "success" | "error" => result,
        _ => return Err("invalid reader timing result".to_string()),
    };
    if elapsed_ms < 0 {
        return Err("reader timing must be non-negative".to_string());
    }
    reader_diag(&format!(
        "reader_timing stage={stage} source_type={source_type} result={result} elapsed_ms={elapsed_ms}"
    ));
    Ok(())
}

/// 打开 WebDAV 上的书籍。
/// 策略(strategy): "auto" **流式优先**（第 69 轮语义翻转）：命中 raw 缓存则本地打开，
/// 否则先按需 range 流式读，失败才整本下载到 raw/ 缓存
/// （实测：整本下载让打开时间 ∝ 文件大小，一本 49MB 的漫画要传 49MB）。
/// "download" 强制整本下载(失败报错); "stream" 直接流式(无 Range 服务器仍需整本)。
/// 若已有缓存则直接复用(秒开)。
/// 这是四层架构的关键: 阅读器只操作本地资源。
/// 下载进度可通过 webdav_download_progress(session) 轮询。
pub async fn open_webdav_book(session: u64, path: String, strategy: String) -> Result<BookInfo> {
    let client = get_session(session)?;
    let origin = client.origin().to_string();
    let cache_ns = format!("webdav|{}|{}", origin, path);
    let strat = parse_strategy(&strategy);

    // 记录本次下载进度(供轮询); stream 模式不下载不注册
    let progress = if strat != OpenStrategy::Stream {
        let file_size = {
            let client = Arc::clone(&client);
            let path = path.clone();
            tokio::task::spawn_blocking(move || client.file_size(&path)).await??
        };
        let p = Arc::new(DownloadProgress::new(file_size));
        downloads().lock().unwrap().insert(session, Arc::clone(&p));
        Some(p)
    } else {
        None
    };

    let book = {
        let client = Arc::clone(&client);
        let path = path.clone();
        tokio::task::spawn_blocking(move || -> Result<Box<dyn document::Document>> {
            match strat {
                OpenStrategy::Download => {
                    // 强制整本: 失败直接报错, 不静默转流式
                    let local_path = client.download_to_raw_cache(&path, progress)?;
                    tracing::info!("WebDAV 整本已缓存: {}", local_path.display());
                    let src = crate::source::local::LocalFile::open(&local_path)?;
                    document::open_document(src, &path)
                }
                OpenStrategy::Stream => {
                    // 缓存优先：已有 raw/ 本地缓存直接本地打开，不联网
                    if let Some(local_path) = webdav::raw_cache_path(client.origin(), &path) {
                        tracing::info!("WebDAV 命中缓存，直接本地打开: {}", local_path.display());
                        let src = crate::source::local::LocalFile::open(&local_path)?;
                        document::open_document(src, &path)
                    } else if client.range_supported(&path)? {
                        let len = client.file_size(&path)?;
                        let src = WebDavFile::new(client, path.clone(), len);
                        document::open_document(src, &path)
                    } else {
                        // 无 Range 服务器无法流式, 只能整本下载(raw/ 回退)
                        let src = client.download_full(&path)?;
                        document::open_document(src, &path)
                    }
                }
                OpenStrategy::Auto => {
                    // 与 UI 文案一致：流式优先，失败才整本下载。
                    if let Some(local_path) = webdav::raw_cache_path(client.origin(), &path) {
                        tracing::info!("WebDAV 命中缓存，直接本地打开: {}", local_path.display());
                        let src = crate::source::local::LocalFile::open(&local_path)?;
                        document::open_document(src, &path)
                    } else {
                        match client.range_supported(&path) {
                            Ok(true) => {
                                let len = client.file_size(&path)?;
                                let src = WebDavFile::new(Arc::clone(&client), path.clone(), len);
                                document::open_document(src, &path)
                            }
                            Ok(false) => {
                                tracing::info!("WebDAV 无 Range 支持，整本下载");
                                let local_path = client.download_to_raw_cache(&path, progress)?;
                                let src = crate::source::local::LocalFile::open(&local_path)?;
                                document::open_document(src, &path)
                            }
                            Err(error) => {
                                tracing::warn!("WebDAV 流式探测失败，回退整本下载: {error}");
                                let local_path = client.download_to_raw_cache(&path, progress)?;
                                let src = crate::source::local::LocalFile::open(&local_path)?;
                                document::open_document(src, &path)
                            }
                        }
                    }
                }
            }
        })
        .await??
    };

    // 下载完成后从跟踪表移除
    if strat != OpenStrategy::Stream {
        downloads().lock().unwrap().remove(&session);
    }

    Ok(register_book(book, &cache_ns))
}

pub(crate) fn get_cloud115_cookie_session(id: u64) -> Result<Arc<Cloud115WebClient>> {
    cloud115_cookie_sessions()
        .lock()
        .unwrap()
        .get(&id)
        .map(Arc::clone)
        .ok_or_else(|| anyhow::anyhow!("115 Cookie 会话不存在，请重新连接"))
}

enum RemoteSessionClient {
    WebDav(Arc<WebDavClient>),
    Smb(Arc<SmbClient>),
    Sftp(Arc<SftpClient>),
    Ftp(Arc<FtpClient>),
    S3(Arc<S3Client>),
    Baidu(Arc<BaiduClient>),
    Cloud115(Arc<Cloud115Client>),
    Cloud115Cookie(Arc<Cloud115WebClient>),
    Quark(Arc<QuarkClient>),
    Mobile139(Arc<Mobile139Client>),
}

struct SessionRemoteAdapter {
    client: RemoteSessionClient,
    root: String,
    opaque_paths: bool,
    path_ids: Mutex<HashMap<String, String>>,
}

impl SessionRemoteAdapter {
    fn provider_path(&self, canonical: &str) -> String {
        if !self.opaque_paths {
            return canonical.to_string();
        }
        let mut ids = self.path_ids.lock().unwrap();
        if let Some(found) = ids.get(&normalize_path(canonical)).cloned() {
            return found;
        }
        // Opaque providers are addressed by provider id (fid / cid / pick
        // code).  Canonical logical paths are SHA-256 ids, never provider
        // addresses.  A well-formed provider id may reach the lookup helper
        // directly (root is the last-resort fallback in `provider_path`).
        if is_probable_provider_id(canonical) {
            ids.insert(normalize_path(canonical), canonical.to_string());
            return canonical.to_string();
        }
        self.root.clone()
    }

    fn map_page(
        &self,
        logical_parent: &str,
        entries: Vec<crate::source::Entry>,
    ) -> Vec<RemoteEntry> {
        entries
            .into_iter()
            .map(|entry| {
                let logical_path = if self.opaque_paths {
                    canonical_child_path(logical_parent, &entry.name)
                } else {
                    normalize_path(&entry.path)
                };
                if self.opaque_paths {
                    self.path_ids
                        .lock()
                        .unwrap()
                        .insert(logical_path.clone(), entry.path.clone());
                }
                RemoteEntry {
                    asset_kind: classify(&entry.name, entry.is_dir),
                    name: entry.name,
                    logical_path,
                    provider_path: Some(entry.path.clone()),
                    is_dir: entry.is_dir,
                    size: (entry.size != 0).then_some(entry.size),
                    mtime: (entry.mtime != 0).then_some(entry.mtime),
                }
            })
            .collect()
    }
}

/// Whether a string looks like an opaque provider id (115 fid / pick code,
/// Quark fid, Baidu path, 139 file id) rather than a generated logical id.
/// Generated logical ids seen here are 64-char lowercase hex digests.
fn is_probable_provider_id(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed == "/" || trimmed.starts_with('/') {
        return false;
    }
    let is_hex64 = trimmed.len() == 64
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase());
    !is_hex64
}

fn canonical_child_path(parent: &str, name: &str) -> String {
    let name = name.trim_matches(['/', '\\']);
    normalize_path(&format!("{}/{}", normalize_path(parent), name))
}

fn retry_after_ms(text: &str) -> Option<u64> {
    ["retry-after-ms=", "retry_after_ms="]
        .iter()
        .find_map(|prefix| {
            text.find(prefix).and_then(|index| {
                text[index + prefix.len()..]
                    .split(|c: char| !c.is_ascii_digit())
                    .next()?
                    .parse()
                    .ok()
            })
        })
}

fn scan_error(error: anyhow::Error) -> RemoteScanError {
    let text = error.to_string().to_ascii_lowercase();
    if text.contains("http 405") || text.contains("http: 405") {
        RemoteScanError::HttpStatus {
            stage: "downurl".into(),
            status: 405,
        }
    } else if text.contains("401")
        || text.contains("登录")
        || text.contains("token")
        || text.contains("认证")
        || text.contains("authentication was rejected")
    {
        RemoteScanError::Unauthorized
    } else if text.contains("直链失效") {
        RemoteScanError::TransientNetwork("direct_link_expired".into())
    } else if text.contains("403")
        || text.contains("权限")
        || text.contains("forbidden")
        || text.contains("access to the smb share or path was denied")
    {
        RemoteScanError::Forbidden
    } else if text.contains("404")
        || text.contains("不存在")
        || text.contains("not found")
        || text.contains("smb share or path was not found")
    {
        RemoteScanError::NotFound
    } else if text.contains("429") || text.contains("频繁") || text.contains("rate") {
        RemoteScanError::RateLimited {
            retry_after_ms: retry_after_ms(&text),
        }
    } else if text.contains("timeout")
        || text.contains("timed out")
        || text.contains("连接")
        || text.contains("network")
        || text.contains("smb server is unreachable")
    {
        RemoteScanError::TransientNetwork("provider_unavailable".into())
    } else {
        RemoteScanError::Provider("provider_error".into())
    }
}

/// Preserve protocol categories from provider Range reads.  The provider
/// clients expose `io::Result` for their streaming API, so only a sanitized
/// classification crosses the adapter boundary; response bodies and URLs
/// are never persisted or shown to the user.
fn scan_io_error(error: io::Error) -> RemoteScanError {
    let text = error.to_string().to_ascii_lowercase();
    if text.contains("http 405") || text.contains("http: 405") {
        RemoteScanError::HttpStatus {
            stage: "range_read".into(),
            status: 405,
        }
    } else if text.contains("401")
        || text.contains("unauthorized")
        || text.contains("authentication was rejected")
    {
        RemoteScanError::Unauthorized
    } else if text.contains("直链失效") {
        // CDN 直链过期是可恢复的：调用方会失效缓存并重取一次；即便重取后仍
        // 失败，也应进入有界重试/长期补偿，而不是被永久 blocked。
        RemoteScanError::TransientNetwork("direct_link_expired".into())
    } else if text.contains("403")
        || text.contains("forbidden")
        || text.contains("access to the smb share or path was denied")
    {
        RemoteScanError::Forbidden
    } else if text.contains("404")
        || text.contains("not found")
        || text.contains("smb share or path was not found")
    {
        RemoteScanError::NotFound
    } else if text.contains("429") || text.contains("rate") || text.contains("频繁") {
        RemoteScanError::RateLimited {
            retry_after_ms: retry_after_ms(&text),
        }
    } else if text.contains("200") && text.contains("range") {
        RemoteScanError::RangeUnavailable
    } else if text.contains("timeout")
        || text.contains("timed out")
        || text.contains("连接")
        || text.contains("network")
        || text.contains("请求失败")
        || text.contains("smb server is unreachable")
    {
        RemoteScanError::TransientNetwork("range_read_failed".into())
    } else {
        RemoteScanError::Provider("range_read_failed".into())
    }
}

/// Classify an error from a *directory listing* call.  A 403 on one folder
/// (permission denied for that directory) is a directory-scoped failure, not
/// an account/session failure; everything else keeps the shared mapping.
fn listing_scan_error(error: anyhow::Error, _path: &str) -> RemoteScanError {
    let text = error.to_string().to_ascii_lowercase();
    let denied = text.contains("403") || text.contains("forbidden") || text.contains("权限");
    if denied {
        return RemoteScanError::DirectoryForbidden;
    }
    scan_error(error)
}

fn is_direct_link_expired_io(error: &io::Error) -> bool {
    let text = error.to_string().to_ascii_lowercase();
    error.kind() == io::ErrorKind::PermissionDenied
        || text.contains("直链失效")
        || text.contains("direct link")
}

impl RemoteProviderAdapter for SessionRemoteAdapter {
    #[flutter_rust_bridge::frb(ignore)]
    fn list(
        &self,
        path: &str,
        cursor: Option<&str>,
    ) -> std::result::Result<(Vec<RemoteEntry>, Option<String>), RemoteScanError> {
        if cursor.is_some() {
            return Err(RemoteScanError::MalformedResponse(
                "unexpected_cursor".into(),
            ));
        }
        let provider_path = self.provider_path(path);
        let entries = match &self.client {
            RemoteSessionClient::WebDav(c) => c.list(&provider_path),
            RemoteSessionClient::Smb(c) => c.list(&provider_path),
            RemoteSessionClient::Sftp(c) => c.list(&provider_path),
            RemoteSessionClient::Ftp(c) => c.list(&provider_path),
            RemoteSessionClient::S3(c) => c.list(&provider_path),
            // Providers with native single-page support implement
            // `list_page`; `list` is their legacy aggregated wrapper and is
            // not used by the scanner.
            RemoteSessionClient::Baidu(_)
            | RemoteSessionClient::Cloud115(_)
            | RemoteSessionClient::Cloud115Cookie(_)
            | RemoteSessionClient::Quark(_)
            | RemoteSessionClient::Mobile139(_) => {
                if cursor.is_some() {
                    return Err(RemoteScanError::MalformedResponse(
                        "pagination_cursor_without_list_page".into(),
                    ));
                }
                return Err(RemoteScanError::Unsupported);
            }
        }
        .map_err(|error| listing_scan_error(error, &provider_path))?;
        let mapped = self.map_page(path, entries);
        Ok((mapped, None))
    }

    #[flutter_rust_bridge::frb(ignore)]
    fn supports_list_pages(&self) -> bool {
        matches!(
            &self.client,
            RemoteSessionClient::Quark(_)
                | RemoteSessionClient::Baidu(_)
                | RemoteSessionClient::Cloud115(_)
                | RemoteSessionClient::Cloud115Cookie(_)
                | RemoteSessionClient::Mobile139(_)
                | RemoteSessionClient::S3(_)
        )
    }

    /// True pagination for providers whose clients expose a single-page call.
    /// Other providers keep the trait default (`Unsupported`), so the engine
    /// falls back to one aggregated `list` call.
    #[flutter_rust_bridge::frb(ignore)]
    fn list_page(
        &self,
        path: &str,
        cursor: Option<&str>,
    ) -> std::result::Result<(Vec<RemoteEntry>, Option<String>), RemoteScanError> {
        let provider_path = self.provider_path(path);
        match &self.client {
            RemoteSessionClient::Quark(client) => {
                let (entries, next) = client
                    .list_page(&provider_path, cursor)
                    .map_err(|e| listing_scan_error(e, &provider_path))?;
                Ok((self.map_page(path, entries), next))
            }
            RemoteSessionClient::Baidu(client) => {
                let (entries, next) = client
                    .list_page(&provider_path, cursor)
                    .map_err(|e| listing_scan_error(e, &provider_path))?;
                Ok((self.map_page(path, entries), next))
            }
            RemoteSessionClient::Cloud115(client) => {
                let (entries, next) = client
                    .list_page(&provider_path, cursor)
                    .map_err(|e| listing_scan_error(e, &provider_path))?;
                Ok((self.map_page(path, entries), next))
            }
            RemoteSessionClient::Cloud115Cookie(client) => {
                let (entries, next) = client
                    .list_page_cursor(&provider_path, cursor)
                    .map_err(|e| listing_scan_error(e, &provider_path))?;
                Ok((self.map_page(path, entries), next))
            }
            RemoteSessionClient::Mobile139(client) => {
                let (entries, next, clean_end) = client
                    .list_page(&provider_path, cursor)
                    .map_err(|e| listing_scan_error(e, &provider_path))?;
                if next.is_none() && !clean_end && cursor.is_some() {
                    return Err(RemoteScanError::MalformedResponse(
                        "pagination_cursor_cycle".into(),
                    ));
                }
                Ok((self.map_page(path, entries), next))
            }
            RemoteSessionClient::S3(client) => {
                let (entries, next, _authoritative_end) = client
                    .list_page_checked(&provider_path, cursor)
                    .map_err(|e| listing_scan_error(e, &provider_path))?;
                Ok((self.map_page(path, entries), next))
            }
            _ => Err(RemoteScanError::Unsupported),
        }
    }

    /// Thrown/cut-off end-of-listing is still only authoritative where the
    /// protocol itself guarantees completeness (currently S3
    /// `IsTruncated=false`; other providers keep `Unverified`).
    #[flutter_rust_bridge::frb(ignore)]
    fn listing_guarantee(&self, path: &str) -> ScanListingGuarantee {
        // `IsTruncated=false` (S3) only means this page sequence reached its
        // end; the ListObjectsV2 API offers no consistent snapshot across
        // pages, so no remote provider can prove a directory's tail today.
        let _ = path;
        ScanListingGuarantee::Unverified
    }

    #[flutter_rust_bridge::frb(ignore)]
    fn file_size(
        &self,
        path: &str,
    ) -> std::result::Result<Option<u64>, RemoteScanError> {
        let provider_path = self.provider_path(path);
        let size = match &self.client {
            RemoteSessionClient::WebDav(client) => client.file_size(&provider_path).ok(),
            RemoteSessionClient::Smb(client) => client.file_size(&provider_path).ok(),
            RemoteSessionClient::Sftp(client) => client.file_size(&provider_path).ok(),
            RemoteSessionClient::Ftp(client) => client.file_size(&provider_path).ok(),
            RemoteSessionClient::S3(client) => client.file_size(&provider_path).ok(),
            _ => None,
        };
        Ok(size)
    }

    #[flutter_rust_bridge::frb(ignore)]
    fn read_range(
        &self,
        path: &str,
        offset: u64,
        length: u64,
    ) -> std::result::Result<Vec<u8>, RemoteScanError> {
        let length = usize::try_from(length).map_err(|_| RemoteScanError::RangeUnavailable)?;
        let mut bytes = vec![0; length];
        let provider_path = self.provider_path(path);
        let read = match &self.client {
            RemoteSessionClient::WebDav(c) => c.read_range(&provider_path, offset, &mut bytes),
            RemoteSessionClient::Smb(c) => c.read_at(&provider_path, offset, &mut bytes),
            RemoteSessionClient::Sftp(c) => c.read_at(&provider_path, offset, &mut bytes),
            RemoteSessionClient::Ftp(c) => c.read_at(&provider_path, offset, &mut bytes),
            RemoteSessionClient::S3(c) => c.read_at(&provider_path, offset, &mut bytes),
            RemoteSessionClient::Baidu(c) => {
                let (url, _) = c.dlink(&provider_path).map_err(scan_error)?;
                c.read_range_with_dlink(&url, &provider_path, offset, &mut bytes)
            }
            RemoteSessionClient::Cloud115(c) => {
                let (url, _) = c.downurl(&provider_path).map_err(scan_error)?;
                c.read_range_url(&url, offset, &mut bytes)
            }
            RemoteSessionClient::Cloud115Cookie(c) => {
                let info = c.downurl(&provider_path).map_err(scan_error)?;
                match c.read_range_url(&info.url, offset, &mut bytes) {
                    Ok(read) => Ok(read),
                    Err(error) if is_direct_link_expired_io(&error) => {
                        c.invalidate_downurl(&provider_path);
                        let refreshed = c.downurl(&provider_path).map_err(scan_error)?;
                        c.read_range_url(&refreshed.url, offset, &mut bytes)
                    }
                    Err(error) => Err(error),
                }
            }
            RemoteSessionClient::Quark(c) => {
                let info = c.downlink(&provider_path).map_err(scan_error)?;
                c.read_range_url(&info.url, offset, &mut bytes)
            }
            RemoteSessionClient::Mobile139(c) => {
                let info = c.downlink(&provider_path).map_err(scan_error)?;
                c.read_range_url(&info.url, offset, &mut bytes)
            }
        }
        .map_err(scan_io_error)?;
        bytes.truncate(read);
        Ok(bytes)
    }

    #[flutter_rust_bridge::frb(ignore)]
    fn read_file_limited(
        &self,
        _path: &str,
        _max_bytes: u64,
    ) -> std::result::Result<Vec<u8>, RemoteScanError> {
        // A provider-specific bounded streaming GET is not available here.
        // Return a typed capability failure instead of falling back to any
        // existing whole-file/archive download method.
        Err(RemoteScanError::RangeUnavailable)
    }

    #[flutter_rust_bridge::frb(ignore)]
    fn normalize_path(&self, path: &str) -> String {
        normalize_path(path)
    }

    #[flutter_rust_bridge::frb(ignore)]
    fn register_path(&self, logical_path: &str, provider_path: &str) {
        self.path_ids
            .lock()
            .unwrap()
            .insert(normalize_path(logical_path), provider_path.to_string());
    }

    #[flutter_rust_bridge::frb(ignore)]
    fn cache_path(&self, logical_path: &str) -> Option<String> {
        if !self.opaque_paths {
            return Some(normalize_path(logical_path));
        }
        self.path_ids
            .lock()
            .unwrap()
            .get(&normalize_path(logical_path))
            .cloned()
    }

    #[flutter_rust_bridge::frb(ignore)]
    fn capabilities(
        &self,
        _path: &str,
        _fingerprint: &str,
    ) -> std::result::Result<RemoteCapabilities, RemoteScanError> {
        let provider_path = self.provider_path(_path);
        let range_read = match &self.client {
            RemoteSessionClient::WebDav(c) => c.range_probe_checked(&provider_path)?.supported,
            RemoteSessionClient::Smb(_) => true,
            RemoteSessionClient::Sftp(_) => true,
            RemoteSessionClient::Ftp(_) => true,
            RemoteSessionClient::S3(_) => true,
            RemoteSessionClient::Baidu(c) => {
                let (url, _) = c.dlink(&provider_path).map_err(scan_error)?;
                c.probe_range_checked(&url)?.supported
            }
            RemoteSessionClient::Cloud115(c) => {
                let (url, _) = c.downurl(&provider_path).map_err(scan_error)?;
                c.probe_checked(&url)?.supported
            }
            RemoteSessionClient::Cloud115Cookie(c) => {
                let info = c.downurl(&provider_path).map_err(scan_error)?;
                c.probe_checked(&info.url)?.supported
            }
            RemoteSessionClient::Quark(c) => {
                let info = c.downlink(&provider_path).map_err(scan_error)?;
                c.probe_checked(&info.url)?.supported
            }
            RemoteSessionClient::Mobile139(c) => {
                let info = c.downlink(&provider_path).map_err(scan_error)?;
                c.probe_checked(&info.url)?.supported
            }
        };
        Ok(RemoteCapabilities {
            range_read,
            pagination: false,
        })
    }
}

fn remote_folder_cache_ns(source_type: &str, session: u64, path: &str) -> Result<String> {
    let origin = match source_type {
        "webdav" => get_session(session)?.origin().to_string(),
        "smb" => get_smb_session(session)?.endpoint().to_string(),
        "sftp" => get_sftp_session(session)?.endpoint().to_string(),
        "baidu" => get_baidu_session(session)?.origin(),
        "115" => {
            if let Ok(client) = get_cloud115_cookie_session(session) {
                client.origin()
            } else {
                get_cloud115_session(session)?.origin()
            }
        }
        "quark" => get_quark_session(session)?.origin(),
        "139" => get_mobile139_session(session)?.origin(),
        _ => return Err(anyhow!("unsupported remote folder source type")),
    };
    Ok(format!("{source_type}|{origin}|{}", normalize_path(path)))
}

fn prime_remote_folder_locator(
    adapter: &dyn RemoteProviderAdapter,
    logical_path: &str,
) -> std::result::Result<(), RemoteScanError> {
    let logical_path = normalize_path(logical_path);
    if logical_path != "/" {
        let mut parent = String::from("/");
        for segment in logical_path.trim_start_matches('/').split('/') {
            let _ = adapter.list(&parent, None)?;
            parent = canonical_child_path(&parent, segment);
        }
    }
    let _ = adapter.list(&logical_path, None)?;
    Ok(())
}

/// Whether a complete, successfully published image-folder manifest exists.
/// This is a local SQLite query and never creates a provider session.
pub fn remote_image_folder_manifest_complete(source_id: String, path: String) -> bool {
    crate::remote_scan::persistence::load_complete_image_folder_manifest(
        &crate::db::get().lock().unwrap(),
        &source_id,
        &path,
    )
    .map(|entries| !entries.is_empty())
    .unwrap_or(false)
}

/// Open a committed remote image folder without creating an archive raw cache.
pub async fn open_remote_folder_book(
    source_type: String,
    source_id: String,
    session: u64,
    path: String,
    title: String,
) -> Result<BookInfo> {
    let entries = crate::remote_scan::persistence::load_complete_image_folder_manifest(
        &crate::db::get().lock().unwrap(),
        &source_id,
        &path,
    )?;
    if entries.is_empty() {
        return Err(anyhow!("remote image-folder manifest is incomplete"));
    }
    let adapter = remote_provider_adapter(&source_type, session, "/")?;
    let path_for_prime = path.clone();
    let adapter_for_prime = Arc::clone(&adapter);
    tokio::task::spawn_blocking(move || {
        prime_remote_folder_locator(adapter_for_prime.as_ref(), &path_for_prime)
            .map_err(|error| anyhow!(error))
    })
    .await??;
    let cache_ns = remote_folder_cache_ns(&source_type, session, &path)?;
    let reader = Arc::new(AdapterFolderReader::new(adapter));
    let book = RemoteFolderBook::open(entries, reader, title)?;
    Ok(register_book(Box::new(book), &cache_ns))
}

/// Whether `session` is still a live runtime session registered in this
/// process (one of the in-memory session maps).  After an app restart all
/// maps are empty, so a persisted token is never treated as a live session.
pub(crate) fn remote_session_is_registered(session: u64) -> bool {
    fn has<T>(cell: &OnceLock<Mutex<HashMap<u64, Arc<T>>>>, session: u64) -> bool {
        cell.get()
            .and_then(|map| map.lock().ok().map(|map| map.contains_key(&session)))
            .unwrap_or(false)
    }
    has(&SESSIONS, session)
        || has(&SFTP_SESSIONS, session)
        || has(&SMB_SESSIONS, session)
        || has(&FTP_SESSIONS, session)
        || has(&S3_SESSIONS, session)
        || has(&BAIDU_SESSIONS, session)
        || has(&CLOUD115_SESSIONS, session)
        || has(&CLOUD115_COOKIE_SESSIONS, session)
        || has(&QUARK_SESSIONS, session)
        || has(&MOBILE139_SESSIONS, session)
}

/// Test-only registration of a disposable WebDAV client (no network I/O).
#[cfg(test)]
pub(crate) fn register_test_webdav_session(id: u64) {
    let (client, _) = WebDavClient::new("http://127.0.0.1:9", "", "").expect("test client");
    sessions().lock().unwrap().insert(id, Arc::new(client));
}

#[cfg(test)]
pub(crate) fn unregister_test_webdav_session(id: u64) {
    sessions().lock().unwrap().remove(&id);
}

pub(crate) fn remote_provider_adapter(
    source_type: &str,
    session: u64,
    root_path: &str,
) -> Result<Arc<dyn RemoteProviderAdapter>> {
    remote_provider_adapter_with_root(source_type, session, root_path, root_path)
}

/// Like [`remote_provider_adapter`], but distinguishes the provider root
/// (opaque id for fid/cid sources) from the canonical logical root path.
/// `SessionRemoteAdapter` resolves opaque paths through its `path_ids` map;
/// the map must start at the provider root, not at the logical hash.
pub(crate) fn remote_provider_adapter_with_root(
    source_type: &str,
    session: u64,
    root_path: &str,
    provider_root: &str,
) -> Result<Arc<dyn RemoteProviderAdapter>> {
    if source_type == "local" {
        return Err(anyhow!("local-only source is not eligible for remote scan"));
    }
    if !supports_remote_scan(source_type) {
        return Err(anyhow!("unsupported remote source type"));
    }
    let (client, default_root, opaque_paths) = match source_type {
        "webdav" => (
            RemoteSessionClient::WebDav(get_session(session)?),
            root_path.to_string(),
            false,
        ),
        "smb" => {
            let client = get_smb_session(session)?;
            let root = client.configured_root_path(root_path)?;
            (RemoteSessionClient::Smb(client), root, false)
        }
        "sftp" => (
            RemoteSessionClient::Sftp(get_sftp_session(session)?),
            if root_path.trim().is_empty() {
                "/".to_string()
            } else {
                root_path.to_string()
            },
            false,
        ),
        "ftp" => {
            let client = get_ftp_session(session)?;
            let root = client.root().to_string();
            (RemoteSessionClient::Ftp(client), root, false)
        }
        "s3" => {
            let client = get_s3_session(session)?;
            let root = client.root().to_string();
            (RemoteSessionClient::S3(client), root, false)
        }
        "baidu" => {
            let client = get_baidu_session(session)?;
            let root = client.root().to_string();
            (RemoteSessionClient::Baidu(client), root, true)
        }
        "115" => {
            if let Ok(client) = get_cloud115_cookie_session(session) {
                let root = client.root().to_string();
                (RemoteSessionClient::Cloud115Cookie(client), root, true)
            } else {
                let client = get_cloud115_session(session)?;
                let root = client.root_id().to_string();
                (RemoteSessionClient::Cloud115(client), root, true)
            }
        }
        "quark" => {
            let client = get_quark_session(session)?;
            let root = client.root().to_string();
            (RemoteSessionClient::Quark(client), root, true)
        }
        "139" => {
            let client = get_mobile139_session(session)?;
            let root = client.root().to_string();
            (RemoteSessionClient::Mobile139(client), root, true)
        }
        _ => unreachable!("source type was validated above"),
    };
    let root = if root_path.trim().is_empty() || root_path == "/" {
        default_root
    } else {
        root_path.to_string()
    };
    // Opaque providers (fid / cid addressed): the scan task's logical path
    // is either the configured literal root ("/" or "/<id>") or a canonical
    // logical id derived from a provider id.  `path_ids` must map that
    // logical path back to the provider address the provider understands
    // (root_id "0" etc.) rather than to a literal path.
    let provider_root = if provider_root.trim().is_empty() {
        root.clone()
    } else {
        provider_root.to_string()
    };
    let logical_root = if root_path.trim().is_empty() {
        "/".to_string()
    } else {
        normalize_path(root_path)
    };
    let mut initial_ids = HashMap::from([("/".to_string(), root.clone())]);
    if opaque_paths {
        initial_ids.insert(logical_root.clone(), provider_root.clone());
        if logical_root != "/" {
            let bare = logical_root.trim_start_matches('/').to_string();
            initial_ids.insert(bare, provider_root.clone());
            initial_ids.insert(logical_root.trim_start_matches('/').to_string(), provider_root.clone());
        }
    }
    let path_ids = Mutex::new(initial_ids);
    Ok(Arc::new(SessionRemoteAdapter {
        client,
        root,
        opaque_paths,
        path_ids,
    }))
}

fn supports_remote_scan(source_type: &str) -> bool {
    matches!(
        source_type,
        "webdav" | "smb" | "sftp" | "ftp" | "s3" | "baidu" | "115" | "quark" | "139"
    )
}

#[cfg(test)]
mod remote_scan_adapter_tests {
    use super::*;

    #[test]
    fn opaque_child_ids_keep_canonical_nested_hierarchy() {
        assert_eq!(
            canonical_child_path("/series", "volume 1"),
            "/series/volume 1"
        );
        assert_eq!(
            canonical_child_path("/series/volume 1", "book.cbz"),
            "/series/volume 1/book.cbz"
        );
    }

    #[test]
    fn retry_after_metadata_is_preserved_without_exposing_the_error() {
        assert!(matches!(
            scan_error(anyhow!("HTTP 429 retry-after-ms=275 secret=hidden")),
            RemoteScanError::RateLimited {
                retry_after_ms: Some(275)
            }
        ));
        let sanitized = format!(
            "{:?}",
            scan_error(anyhow!(
                "network Authorization=Bearer-secret cookie=session-secret https://signed.example/x?token=secret"
            ))
        );
        for secret in [
            "Bearer-secret",
            "session-secret",
            "signed.example",
            "token=secret",
        ] {
            assert!(!sanitized.contains(secret));
        }
    }

    #[test]
    fn expired_115_direct_link_is_transient_not_forbidden() {
        let error = scan_io_error(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "115 直链失效，请重试",
        ));
        assert!(matches!(
            error,
            RemoteScanError::TransientNetwork(ref code) if code == "direct_link_expired"
        ));
        assert!(is_direct_link_expired_io(&io::Error::new(
            io::ErrorKind::PermissionDenied,
            "115 直链失效，请重试"
        )));
        // A real 403 without direct-link semantics is still a permission blocker.
        let forbidden = scan_io_error(io::Error::new(io::ErrorKind::PermissionDenied, "HTTP 403 Forbidden"));
        assert_eq!(forbidden, RemoteScanError::Forbidden);
    }

    #[test]
    fn provider_factory_contract_covers_every_remote_source_and_excludes_local_only_sources() {
        for source_type in ["webdav", "smb", "sftp", "baidu", "115", "quark", "139"] {
            assert!(supports_remote_scan(source_type), "{source_type}");
        }
        for source_type in ["local", "m8", "unknown"] {
            assert!(!supports_remote_scan(source_type), "{source_type}");
        }
    }
}

/// 查询当前下载进度(0.0 ~ 1.0),若 session 不在下载中则返回 1.0。
pub fn webdav_download_progress(session: u64) -> f64 {
    downloads()
        .lock()
        .unwrap()
        .get(&session)
        .map(|p| p.fraction())
        .unwrap_or(1.0)
}

/// 检查某 WebDAV 漫画是否已有 raw/ 本地缓存。
pub fn webdav_has_raw_cache(session: u64, path: String) -> bool {
    let client = match get_session(session) {
        Ok(c) => c,
        Err(_) => return false,
    };
    webdav::raw_cache_path(client.origin(), &path).is_some()
}

/// 缓存命中时直接本地打开远程书（封面编辑器等纯本地操作），全程不联网。
/// 未命中返回 `Ok(None)`，由调用方回退到策略打开（auto/download/stream）。
/// 命中时复用对应书源的 page/ 磁盘缓存命名空间，翻页与封面可直接命中本地。
pub async fn open_cached_remote_book(
    kind: String,
    session: u64,
    path: String,
) -> Result<Option<BookInfo>, String> {
    // 按书源类型解析 raw/ 缓存路径与缓存命名空间（与 open_*_book 保持一致）
    let (local_path, cache_ns) = match kind.as_str() {
        "webdav" => {
            let client = get_session(session).map_err(|e| e.to_string())?;
            let origin = client.origin().to_string();
            (
                webdav::raw_cache_path(&origin, &path),
                format!("webdav|{}|{}", origin, path),
            )
        }
        "smb" => {
            let client = get_smb_session(session).map_err(|e| e.to_string())?;
            let endpoint = client.endpoint().to_string();
            (
                client.raw_cache_path(&path),
                format!("smb|{}|{}", endpoint, path),
            )
        }
        "sftp" => {
            let client = get_sftp_session(session).map_err(|e| e.to_string())?;
            let endpoint = client.endpoint().to_string();
            (
                sftp_source::raw_cache_path(&endpoint, &path),
                format!("sftp|{}|{}", endpoint, path),
            )
        }
        "baidu" => {
            let client = get_baidu_session(session).map_err(|e| e.to_string())?;
            let origin = client.origin();
            (
                baidu_source::raw_cache_path(&origin, &path),
                format!("baidu|{}|{}", origin, path),
            )
        }
        "115" => {
            // Cookie 模式与官方 APP ID 模式会话表不同：先查 Cookie 表，再查设备表
            if let Some(client) = cloud115_cookie_sessions()
                .lock()
                .unwrap()
                .get(&session)
                .cloned()
            {
                let origin = client.origin();
                (
                    cloud115_source::web_raw_cache_path(&origin, &path),
                    format!("115|{}|{}", origin, path),
                )
            } else {
                let client = get_cloud115_session(session).map_err(|e| e.to_string())?;
                let origin = client.origin();
                (
                    cloud115_source::raw_cache_path(&origin, &path),
                    format!("115|{}|{}", origin, path),
                )
            }
        }
        "quark" => {
            let client = get_quark_session(session).map_err(|e| e.to_string())?;
            let origin = client.origin();
            (
                quark_source::raw_cache_path(&origin, &path),
                format!("quark|{}|{}", origin, path),
            )
        }
        "139" => {
            let client = get_mobile139_session(session).map_err(|e| e.to_string())?;
            let origin = client.origin();
            (
                mobile139_source::raw_cache_path(&origin, &path),
                format!("139|{}|{}", origin, path),
            )
        }
        _ => return Err(format!("未知远程书源类型: {kind}")),
    };

    let local_path = match local_path {
        Some(p) => p,
        None => return Ok(None),
    };

    let cache_ns_open = cache_ns.clone();
    let book = tokio::task::spawn_blocking(move || -> Result<Box<dyn document::Document>> {
        // 缓存目录里的文件名即真实文件名（下载时按源文件名落盘）
        let name = local_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file.cbz".to_string());
        let src = crate::source::local::LocalFile::open(&local_path)?;
        document::open_document(src, &name)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())?;

    Ok(Some(register_book(book, &cache_ns_open)))
}

/// 上传文件到 WebDAV 路径（P2 同步包推送）。
pub async fn webdav_upload_file(session: u64, path: String, data: Vec<u8>) -> Result<(), String> {
    let client = get_session(session).map_err(|e| e.to_string())?;
    tokio::task::spawn_blocking(move || client.upload_file(&path, &data))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

/// 下载 WebDAV 文件到内存（P2 同步包拉取）。
pub async fn webdav_download_file(session: u64, path: String) -> Result<Vec<u8>, String> {
    let client = get_session(session).map_err(|e| e.to_string())?;
    tokio::task::spawn_blocking(move || client.download_file(&path))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

/// 在 WebDAV 服务器幂等创建目录（P2 同步目录准备）。
pub async fn webdav_make_dir(session: u64, path: String) -> Result<(), String> {
    let client = get_session(session).map_err(|e| e.to_string())?;
    tokio::task::spawn_blocking(move || client.make_dir(&path))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

/// 删除 WebDAV 文件（归档清理，404 视为已删除）。
pub async fn webdav_delete_file(session: u64, path: String) -> Result<(), String> {
    let client = get_session(session).map_err(|e| e.to_string())?;
    tokio::task::spawn_blocking(move || client.delete_file(&path))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

/// SMB 会话信息。
pub struct SmbSessionInfo {
    pub id: u64,
    pub root: String,
    pub capability_label: String,
}

/// 连接 SMB2/3 共享并建立只读来源会话。
pub async fn smb_connect(
    host: String,
    port: u16,
    share: String,
    root_path: String,
    username: String,
    password: String,
) -> Result<SmbSessionInfo> {
    let client = tokio::task::spawn_blocking(move || {
        SmbClient::connect(&host, port, &share, &root_path, &username, &password)
    })
    .await??;
    let root = client.configured_root_path("/")?;
    let id = next_id();
    smb_sessions().lock().unwrap().insert(id, Arc::new(client));
    Ok(SmbSessionInfo {
        id,
        root,
        capability_label: "smb2/3".to_string(),
    })
}

/// 断开 SMB 会话并在 blocking 线程释放其 Tokio runtime。
pub async fn smb_disconnect(id: u64) {
    let client = smb_sessions().lock().unwrap().remove(&id);
    if let Some(client) = client {
        let _ = tokio::task::spawn_blocking(move || {
            let _ = client.disconnect();
            drop(client);
        })
        .await;
    }
}

/// 列出 SMB 共享内的目录。
pub async fn smb_list(session: u64, path: String) -> Result<Vec<DirEntry>> {
    let client = get_smb_session(session)?;
    let entries = tokio::task::spawn_blocking(move || client.list(&path)).await??;
    Ok(entries
        .into_iter()
        .map(|entry| DirEntry {
            name: entry.name,
            path: entry.path,
            is_dir: entry.is_dir,
            size: entry.size,
            mtime: entry.mtime,
        })
        .collect())
}

/// 打开 SMB 共享中的漫画，支持下载缓存与随机流式读取。
pub async fn open_smb_book(session: u64, path: String, strategy: String) -> Result<BookInfo> {
    let client = get_smb_session(session)?;
    let endpoint = client.endpoint().to_string();
    let cache_ns = format!("smb|{}|{}", endpoint, path);
    let strat = parse_strategy(&strategy);

    let progress = if strat != OpenStrategy::Stream {
        let file_size = {
            let client = Arc::clone(&client);
            let path = path.clone();
            tokio::task::spawn_blocking(move || client.file_size(&path)).await??
        };
        let progress = Arc::new(DownloadProgress::new(file_size));
        smb_downloads()
            .lock()
            .unwrap()
            .insert(session, Arc::clone(&progress));
        Some(progress)
    } else {
        None
    };

    let book = {
        let client = Arc::clone(&client);
        let path = path.clone();
        tokio::task::spawn_blocking(move || -> Result<Box<dyn document::Document>> {
            let open_local =
                |local_path: std::path::PathBuf| -> Result<Box<dyn document::Document>> {
                    let source = crate::source::local::LocalFile::open(&local_path)?;
                    document::open_document(source, &path)
                };
            match strat {
                OpenStrategy::Download => {
                    let local_path = client.download_to_raw_cache(&path, progress)?;
                    open_local(local_path)
                }
                OpenStrategy::Stream => {
                    if let Some(local_path) = client.raw_cache_path(&path) {
                        open_local(local_path)
                    } else {
                        let source = client.open_file(&path)?;
                        document::open_document(source, &path)
                    }
                }
                OpenStrategy::Auto => {
                    // 与 UI 文案一致：流式优先，失败才整本下载。
                    if let Some(local_path) = client.raw_cache_path(&path) {
                        open_local(local_path)
                    } else {
                        match client.open_file(&path) {
                            Ok(source) => document::open_document(source, &path),
                            Err(error) => {
                                tracing::warn!("SMB 流式打开失败，回退整本下载: {error}");
                                let local_path = client.download_to_raw_cache(&path, progress)?;
                                open_local(local_path)
                            }
                        }
                    }
                }
            }
        })
        .await??
    };

    if strat != OpenStrategy::Stream {
        smb_downloads().lock().unwrap().remove(&session);
    }
    Ok(register_book(book, &cache_ns))
}

/// 查询 SMB 整本缓存下载进度。
pub fn smb_download_progress(session: u64) -> f64 {
    smb_downloads()
        .lock()
        .unwrap()
        .get(&session)
        .map(|progress| progress.fraction())
        .unwrap_or(1.0)
}

/// 检查 SMB 漫画是否已有 raw 缓存。
pub fn smb_has_raw_cache(session: u64, path: String) -> bool {
    get_smb_session(session)
        .ok()
        .and_then(|client| client.raw_cache_path(&path))
        .is_some()
}

/// 生成 SMB 共享文件封面；远端路径永不作为本地文件系统路径读取。
pub async fn smb_cover(
    session: u64,
    path: String,
    page: u32,
    width: u32,
    height: u32,
    crop: Option<CropRect>,
) -> Result<PageImage> {
    let client = get_smb_session(session)?;
    let crop_tuple = crop.as_ref().map(|rect| (rect.x, rect.y, rect.w, rect.h));
    let cache_path = client.raw_cache_candidate_path(&path)?;
    let cache_path_string = cache_path.to_string_lossy();
    if let Some((rgba, cached_width, cached_height)) =
        cache::cover_cache_read(&cache_path_string, page, width, height, crop_tuple)
    {
        return Ok(PageImage {
            rgba,
            width: cached_width,
            height: cached_height,
        });
    }

    let client_for_read = Arc::clone(&client);
    let path_for_read = path.clone();
    let image = tokio::task::spawn_blocking(move || -> Result<crate::decode::DecodedImage> {
        let governor = crate::reader::blocking_request_governor();
        let _permit = governor.acquire(crate::reader::RequestPriority::Cover)?;
        if let Some(local_path) = client_for_read.raw_cache_path(&path_for_read) {
            let source = crate::source::local::LocalFile::open(&local_path)?;
            let book = document::open_document(source, &path_for_read)?;
            let bytes = book.page_bytes(page)?;
            let crop = crop.map(|rect| (rect.x, rect.y, rect.w, rect.h));
            return crate::decode::decode_cover(&bytes, width, height, crop);
        }
        let source = client_for_read.open_file(&path_for_read)?;
        let book = document::open_document(source, &path_for_read)?;
        let bytes = book.page_bytes(page)?;
        let crop = crop.map(|rect| (rect.x, rect.y, rect.w, rect.h));
        crate::decode::decode_cover(&bytes, width, height, crop)
    })
    .await??;

    let _ = cache::cover_cache_write(
        &cache_path_string,
        page,
        width,
        height,
        crop_tuple,
        &image.rgba,
    );
    Ok(PageImage {
        rgba: image.rgba,
        width: image.width,
        height: image.height,
    })
}

/// SFTP 会话信息。
pub struct SftpSessionInfo {
    pub id: u64,
    pub root: String,
    /// 能力标记（Dart 侧显示用）。
    pub capability_label: String, // "sftp"
    pub host_fingerprint: String,
}

/// Read an SSH server fingerprint without sending credentials.
pub async fn sftp_probe_host_key(host: String, port: u16) -> Result<String> {
    tokio::task::spawn_blocking(move || SftpClient::probe_host_key(&host, port)).await?
}

/// Connect to SFTP only after the caller has explicitly trusted its host key.
pub async fn sftp_connect(
    host: String,
    port: u16,
    username: String,
    auth_method: String,
    password: String,
    private_key: String,
    key_passphrase: String,
    expected_fingerprint: String,
) -> Result<SftpSessionInfo> {
    let client = tokio::task::spawn_blocking(move || {
        SftpClient::connect(
            &host,
            port,
            &username,
            &auth_method,
            &password,
            &private_key,
            &key_passphrase,
            &expected_fingerprint,
        )
    })
    .await??;
    let host_fingerprint = client.host_fingerprint().to_string();
    let id = next_id();
    sftp_sessions().lock().unwrap().insert(id, Arc::new(client));
    Ok(SftpSessionInfo {
        id,
        root: "/".to_string(),
        capability_label: "sftp".to_string(),
        host_fingerprint,
    })
}

/// 断开 SFTP 会话（在 blocking 线程释放连接与 runtime）。
pub async fn sftp_disconnect(id: u64) {
    let client = sftp_sessions().lock().unwrap().remove(&id);
    if let Some(client) = client {
        let _ = tokio::task::spawn_blocking(move || {
            client.disconnect();
            drop(client);
        })
        .await;
    }
}

/// 列出 SFTP 目录内容（目录在前,自然排序）。
pub async fn sftp_list(session: u64, path: String) -> Result<Vec<DirEntry>> {
    let client = get_sftp_session(session)?;
    let entries = tokio::task::spawn_blocking(move || client.list(&path)).await??;
    Ok(entries
        .into_iter()
        .map(|e| DirEntry {
            name: e.name,
            path: e.path,
            is_dir: e.is_dir,
            size: e.size,
            mtime: e.mtime,
        })
        .collect())
}

/// 打开 SFTP 上的书籍，strategy 见 [`open_webdav_book`]。
/// 整本下载优先（进度经 sftp_download_progress 轮询）；失败回退 SftpFile 流式。
pub async fn open_sftp_book(session: u64, path: String, strategy: String) -> Result<BookInfo> {
    let client = get_sftp_session(session)?;
    let endpoint = client.endpoint().to_string();
    let cache_ns = format!("sftp|{}|{}", endpoint, path);
    let strat = parse_strategy(&strategy);

    let progress = if strat != OpenStrategy::Stream {
        let file_size = {
            let client = Arc::clone(&client);
            let path = path.clone();
            tokio::task::spawn_blocking(move || client.file_size(&path)).await??
        };
        let p = Arc::new(DownloadProgress::new(file_size));
        sftp_downloads()
            .lock()
            .unwrap()
            .insert(session, Arc::clone(&p));
        Some(p)
    } else {
        None
    };

    let book = {
        let client = Arc::clone(&client);
        let path = path.clone();
        tokio::task::spawn_blocking(move || -> Result<Box<dyn document::Document>> {
            let open_local =
                |local_path: std::path::PathBuf| -> Result<Box<dyn document::Document>> {
                    let src = crate::source::local::LocalFile::open(&local_path)?;
                    document::open_document(src, &path)
                };
            match strat {
                OpenStrategy::Download => {
                    let local_path = client.download_to_raw_cache(&path, progress)?;
                    tracing::info!("SFTP 整本已缓存: {}", local_path.display());
                    open_local(local_path)
                }
                OpenStrategy::Stream => {
                    // 缓存优先：已有 raw/ 本地缓存直接本地打开，不联网
                    if let Some(local_path) = sftp_source::raw_cache_path(client.endpoint(), &path)
                    {
                        tracing::info!("SFTP 命中缓存，直接本地打开: {}", local_path.display());
                        open_local(local_path)
                    } else {
                        let len = client.file_size(&path)?;
                        let src = sftp_source::SftpFile::new(client, path.clone(), len);
                        document::open_document(src, &path)
                    }
                }
                OpenStrategy::Auto => {
                    // 与 UI 文案一致：流式优先，失败才整本下载。
                    if let Some(local_path) = sftp_source::raw_cache_path(client.endpoint(), &path)
                    {
                        tracing::info!("SFTP 命中缓存，直接本地打开: {}", local_path.display());
                        open_local(local_path)
                    } else {
                        match client.file_size(&path) {
                            Ok(len) => {
                                let src = sftp_source::SftpFile::new(client, path.clone(), len);
                                document::open_document(src, &path)
                            }
                            Err(error) => {
                                tracing::warn!("SFTP 流式打开失败，回退整本下载: {error}");
                                let local_path = client.download_to_raw_cache(&path, progress)?;
                                open_local(local_path)
                            }
                        }
                    }
                }
            }
        })
        .await??
    };

    if strat != OpenStrategy::Stream {
        sftp_downloads().lock().unwrap().remove(&session);
    }

    Ok(register_book(book, &cache_ns))
}

/// 查询 SFTP 下载进度（0.0 ~ 1.0），非下载中返回 1.0。
pub fn sftp_download_progress(session: u64) -> f64 {
    sftp_downloads()
        .lock()
        .unwrap()
        .get(&session)
        .map(|p| p.fraction())
        .unwrap_or(1.0)
}

/// 检查某 SFTP 漫画是否已有 raw/ 本地缓存。
pub fn sftp_has_raw_cache(session: u64, path: String) -> bool {
    let client = match get_sftp_session(session) {
        Ok(c) => c,
        Err(_) => return false,
    };
    client.raw_cache_path(&path).is_some()
}

/// 生成 SFTP 书籍封面缩略图（优先 cover/ 磁盘缓存 → raw/ 本地缓存 → 流式解码）。
pub async fn sftp_cover(
    session: u64,
    path: String,
    page: u32,
    width: u32,
    height: u32,
    crop: Option<CropRect>,
) -> Result<PageImage> {
    let client = get_sftp_session(session)?;
    let endpoint = client.endpoint().to_string();
    let crop_tuple = crop.as_ref().map(|r| (r.x, r.y, r.w, r.h));
    let cache_lookup_path = client
        .raw_cache_path(&path)
        .or_else(|| Some(std::path::PathBuf::from(&path)));
    if let Some(ref lookup) = cache_lookup_path {
        let lookup_str = lookup.to_string_lossy();
        if let Some((rgba, w, h)) =
            cache::cover_cache_read(&lookup_str, page, width, height, crop_tuple)
        {
            return Ok(PageImage {
                rgba,
                width: w,
                height: h,
            });
        }
    }
    let endpoint_clone = endpoint.clone();
    let path_clone = path.clone();
    let client_clone = Arc::clone(&client);
    let img = tokio::task::spawn_blocking(move || -> Result<crate::decode::DecodedImage> {
        let governor = crate::reader::blocking_request_governor();
        let _permit = governor.acquire(crate::reader::RequestPriority::Cover)?;
        if let Some(local_path) = sftp_source::raw_cache_path(&endpoint_clone, &path_clone) {
            let src = crate::source::local::LocalFile::open(&local_path)?;
            let book = document::open_document(src, &path_clone)?;
            let bytes = book.page_bytes(page)?;
            let crop = crop.map(|r| (r.x, r.y, r.w, r.h));
            return crate::decode::decode_cover(&bytes, width, height, crop);
        }
        let len = client_clone.file_size(&path_clone)?;
        let src = sftp_source::SftpFile::new(client_clone, path_clone.clone(), len);
        let book = document::open_document(src, &path_clone)?;
        let bytes = book.page_bytes(page)?;
        let crop = crop.map(|r| (r.x, r.y, r.w, r.h));
        crate::decode::decode_cover(&bytes, width, height, crop)
    })
    .await??;
    let cache_write_path = client
        .raw_cache_path(&path)
        .or_else(|| Some(std::path::PathBuf::from(&path)));
    if let Some(ref wp) = cache_write_path {
        let _ = cache::cover_cache_write(
            &wp.to_string_lossy(),
            page,
            width,
            height,
            crop_tuple,
            &img.rgba,
        );
    }
    Ok(PageImage {
        rgba: img.rgba,
        width: img.width,
        height: img.height,
    })
}

// ============================================================
// 115 网页扫码 Cookie 模式（无需 APP ID，115 App 扫码即可）
// ============================================================

/// 115 网页扫码二维码载荷。
pub struct Cloud115CookieQrPayload {
    pub uid: String,
    pub time: i64,
    pub sign: String,
    pub qrcode: String,
}

/// 115 Cookie 模式会话信息。
pub struct Cloud115CookieSessionInfo {
    pub id: u64,
    pub root: String,
    pub capability_label: String,
    /// 当前会话 Cookie（与 DB 不一致时 Dart 回写）。
    pub cookie: String,
}

/// 第一步：获取 115 网页登录二维码（无需 APP ID）。
pub async fn cloud115_cookie_qr_start() -> Result<Cloud115CookieQrPayload> {
    let p = tokio::task::spawn_blocking(cloud115_source::web_qr_start).await??;
    Ok(Cloud115CookieQrPayload {
        uid: p.uid,
        time: p.time,
        sign: p.sign,
        qrcode: p.qrcode,
    })
}

/// 第二步：轮询扫码状态（0 等待 / 1 已扫 / 2 已登录 / -1 过期 / -2 取消）。
pub async fn cloud115_cookie_qr_poll(uid: String, time: i64, sign: String) -> Result<i32> {
    tokio::task::spawn_blocking(move || cloud115_source::web_qr_poll(&uid, time, &sign)).await?
}

/// 第三步：扫码成功后换取 Cookie（`k=v; k2=v2`，末尾不带 `;`）。
pub async fn cloud115_cookie_qr_result(uid: String, app: String) -> Result<String> {
    tokio::task::spawn_blocking(move || cloud115_source::web_qr_cookie(&uid, &app)).await?
}

// ============================================================
// 夸克网页扫码登录（Cookie 模式，免 F12）
// ============================================================

/// 夸克扫码载荷：`token`/`requestId` 用于轮询，`qrcode` 用于渲染二维码。
pub struct QuarkQrPayload {
    pub token: String,
    pub request_id: String,
    pub qrcode: String,
}

/// 第一步：获取夸克网页登录二维码（手机夸克 App 扫码）。
pub async fn quark_qr_start() -> Result<QuarkQrPayload> {
    let payload = tokio::task::spawn_blocking(quark_source::web_qr_start).await??;
    Ok(QuarkQrPayload {
        token: payload.token,
        request_id: payload.request_id,
        qrcode: payload.qrcode,
    })
}

/// 第二步：轮询扫码状态（0 等待 / 2 已登录 / -1 失败或过期）。
pub async fn quark_qr_poll(token: String, request_id: String) -> Result<i32> {
    tokio::task::spawn_blocking(move || quark_source::web_qr_poll(&token, &request_id)).await?
}

/// 第三步：扫码确认后换取 Cookie（`k=v; k2=v2`）。
pub async fn quark_qr_result(token: String, request_id: String) -> Result<String> {
    tokio::task::spawn_blocking(move || quark_source::web_qr_cookie(&token, &request_id)).await?
}

/// 移动云盘扫码登录二维码。
pub struct Mobile139QrPayload {
    pub token: String,
    pub qrcode: String,
    pub expires_at_ms: i64,
}

/// 移动云盘扫码状态：0 等待 / 1 已扫码待确认 / 2 已确认 / 3 过期 / 4 取消 / -1 失败。
pub struct Mobile139QrPoll {
    pub status: i32,
    pub message: String,
}

/// 移动云盘扫码成功后的登录信息。
pub struct Mobile139LoginInfo {
    pub authorization: String,
    pub account: String,
}

/// 第一步：获取移动云盘扫码登录二维码（手机「中国移动云盘」App 扫码）。
pub async fn mobile139_qr_start() -> Result<Mobile139QrPayload> {
    let payload = tokio::task::spawn_blocking(mobile139_source::qr_start).await??;
    Ok(Mobile139QrPayload {
        token: payload.token,
        qrcode: payload.qrcode,
        expires_at_ms: payload.expires_at_ms,
    })
}

/// 第二步：轮询扫码状态。
pub async fn mobile139_qr_poll(token: String) -> Result<Mobile139QrPoll> {
    let poll = tokio::task::spawn_blocking(move || mobile139_source::qr_poll(&token)).await??;
    Ok(Mobile139QrPoll {
        status: poll.status,
        message: poll.message,
    })
}

/// 第三步：取出扫码成功后的 Authorization/账号（消费会话）。
pub async fn mobile139_qr_result(token: String) -> Result<Mobile139LoginInfo> {
    let login = tokio::task::spawn_blocking(move || mobile139_source::qr_take_login(&token))
        .await??;
    Ok(Mobile139LoginInfo {
        authorization: login.authorization,
        account: login.account,
    })
}

/// 取消扫码并清空内存中的会话密钥。
pub fn mobile139_qr_cancel(token: String) {
    mobile139_source::qr_cancel(&token);
}

/// 连接 115（Cookie 模式）：列表根目录做连通性测试，返回会话。
pub async fn cloud115_cookie_connect(
    cookie: String,
    root_id: String,
) -> Result<Cloud115CookieSessionInfo> {
    let (client, root) =
        tokio::task::spawn_blocking(move || -> Result<(Cloud115WebClient, String)> {
            let client = Cloud115WebClient::new(&cookie, &root_id)?;
            client.check()?; // 列表根目录，登录失效会在这里暴露
            let root = client.root().to_string();
            Ok((client, root))
        })
        .await??;
    let id = next_id();
    let session_cookie = client.cookie();
    cloud115_cookie_sessions()
        .lock()
        .unwrap()
        .insert(id, Arc::new(client));
    Ok(Cloud115CookieSessionInfo {
        id,
        root,
        capability_label: "115".to_string(),
        cookie: session_cookie,
    })
}

/// 断开 115 Cookie 会话。
pub async fn cloud115_cookie_disconnect(id: u64) {
    let client = cloud115_cookie_sessions().lock().unwrap().remove(&id);
    if let Some(client) = client {
        let _ = tokio::task::spawn_blocking(move || drop(client)).await;
    }
}

/// 列出 115 目录（path 为文件夹 ID，根目录 `0`）。
pub async fn cloud115_cookie_list(session: u64, path: String) -> Result<Vec<DirEntry>> {
    let client = cloud115_cookie_sessions()
        .lock()
        .unwrap()
        .get(&session)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("115 Cookie 会话不存在，请重新连接"))?;
    let entries = tokio::task::spawn_blocking(move || client.list(&path)).await??;
    Ok(entries
        .into_iter()
        .map(|e| DirEntry {
            name: e.name,
            path: e.path,
            is_dir: e.is_dir,
            size: e.size,
            mtime: e.mtime,
        })
        .collect())
}

/// Lists one level of existing target folders for the Cookie BT destination
/// picker. This is a bounded read-only request on the already cached session.
pub async fn cloud115_cookie_bt_list_child_folders(
    session: u64,
    parent_id: String,
) -> Result<Vec<cloud115_source::Cloud115BtFolder>> {
    let client = cloud115_cookie_sessions()
        .lock()
        .unwrap()
        .get(&session)
        .cloned()
        .ok_or_else(|| anyhow!("115 Cookie 会话不存在；为避免影响登录状态，本操作不会重新连接"))?;
    tokio::task::spawn_blocking(move || client.bt_list_child_folders(&parent_id)).await?
}

/// Validate one checked EH Torrent and query the existing Cookie session for
/// the exact target directory and duplicate-task state. This operation is
/// read-only and reuses the reader's Cookie client, rate gate, and WAF cooldown.
pub async fn cloud115_cookie_bt_readonly_preflight(
    session: u64,
    output_dir: String,
    relative_file: String,
    expected_info_hash: String,
    target: cloud115_source::Cloud115BtFolderSelection,
) -> Result<cloud115_source::Cloud115BtPreflight> {
    let client = cloud115_cookie_sessions()
        .lock()
        .unwrap()
        .get(&session)
        .cloned()
        .ok_or_else(|| anyhow!("115 Cookie 会话不存在，请重新连接"))?;
    tokio::task::spawn_blocking(move || {
        client.bt_readonly_preflight(&output_dir, &relative_file, &expected_info_hash, &target)
    })
    .await?
}

/// Remove only the checked local Torrent, and only after this existing Cookie
/// session confirms that the expected account has a positive same-hash task.
pub async fn cloud115_cookie_bt_delete_local_if_remote_task_found(
    session: u64,
    output_dir: String,
    relative_file: String,
    expected_info_hash: String,
    expected_account_id: String,
    target: cloud115_source::Cloud115BtFolderSelection,
) -> Result<()> {
    let client = cloud115_cookie_sessions()
        .lock()
        .unwrap()
        .get(&session)
        .cloned()
        .ok_or_else(|| anyhow!("115 Cookie 会话不存在；为避免影响登录状态，本操作不会重新连接"))?;
    tokio::task::spawn_blocking(move || {
        client.bt_delete_local_torrent_if_remote_task_found(
            &output_dir,
            &relative_file,
            &expected_info_hash,
            &expected_account_id,
            &target,
        )
    })
    .await?
}

/// Upload and parse one checked EH Torrent through the existing Cookie source
/// session. This is called only after the Flutter UI's explicit upload
/// confirmation; it does not create or refresh a session.
pub async fn cloud115_cookie_bt_upload_and_parse(
    session: u64,
    output_dir: String,
    relative_file: String,
    expected_info_hash: String,
    target: cloud115_source::Cloud115BtFolderSelection,
) -> Result<cloud115_source::Cloud115BtUploadParseResult> {
    let client = cloud115_cookie_sessions()
        .lock()
        .unwrap()
        .get(&session)
        .cloned()
        .ok_or_else(|| anyhow!("115 Cookie 会话不存在；为避免影响登录状态，本操作不会重新连接"))?;
    tokio::task::spawn_blocking(move || {
        client.bt_upload_and_parse(&output_dir, &relative_file, &expected_info_hash, &target)
    })
    .await?
}

/// Read-only recovery after an uncertain Torrent upload. This never repeats
/// the upload POST.
pub async fn cloud115_cookie_bt_confirm_upload_parse(
    session: u64,
    output_dir: String,
    relative_file: String,
    expected_info_hash: String,
    target: cloud115_source::Cloud115BtFolderSelection,
    pick_code: Option<String>,
) -> Result<cloud115_source::Cloud115BtUploadParseResult> {
    let client = cloud115_cookie_sessions()
        .lock()
        .unwrap()
        .get(&session)
        .cloned()
        .ok_or_else(|| anyhow!("115 Cookie 会话不存在；为避免影响登录状态，本操作不会重新连接"))?;
    tokio::task::spawn_blocking(move || {
        client.bt_confirm_upload_parse(
            &output_dir,
            &relative_file,
            &expected_info_hash,
            &target,
            pick_code,
        )
    })
    .await?
}

/// Submit exactly one BT task after an explicit UI confirmation. The native
/// method performs an immediate duplicate check and never retries the POST.
pub async fn cloud115_cookie_bt_submit_once(
    session: u64,
    output_dir: String,
    relative_file: String,
    expected_info_hash: String,
    target: cloud115_source::Cloud115BtFolderSelection,
    wanted_indices: Vec<u32>,
) -> Result<cloud115_source::Cloud115BtSubmitResult> {
    let client = cloud115_cookie_sessions()
        .lock()
        .unwrap()
        .get(&session)
        .cloned()
        .ok_or_else(|| anyhow!("115 Cookie 会话不存在；为避免影响登录状态，本操作不会重新连接"))?;
    tokio::task::spawn_blocking(move || {
        client.bt_submit_once(
            &output_dir,
            &relative_file,
            &expected_info_hash,
            &target,
            &wanted_indices,
        )
    })
    .await?
}

/// Read-only lookup of one BT task by the current Cookie account and verified
/// target folder.
pub async fn cloud115_cookie_bt_task_status(
    session: u64,
    info_hash: String,
    target: cloud115_source::Cloud115BtFolderSelection,
) -> Result<cloud115_source::Cloud115BtTaskStatus> {
    let client = cloud115_cookie_sessions()
        .lock()
        .unwrap()
        .get(&session)
        .cloned()
        .ok_or_else(|| anyhow!("115 Cookie 会话不存在；为避免影响登录状态，本操作不会重新连接"))?;
    tokio::task::spawn_blocking(move || client.bt_task_status(&info_hash, &target)).await?
}

/// One bounded read-only task-list snapshot through the already-owned Cookie
/// session. This path has no upload or submit call.
pub async fn cloud115_cookie_bt_task_snapshot(
    session: u64,
) -> Result<cloud115_source::Cloud115BtTaskSnapshot> {
    let client = cloud115_cookie_sessions()
        .lock()
        .unwrap()
        .get(&session)
        .cloned()
        .ok_or_else(|| anyhow!("115 Cookie 会话不存在；为避免影响登录状态，本操作不会重新连接"))?;
    tokio::task::spawn_blocking(move || client.bt_task_snapshot()).await?
}

/// 打开 115 上的书籍（path 为 pickcode，三态策略）。
pub async fn open_cloud115_cookie_book(
    session: u64,
    path: String,
    strategy: String,
) -> Result<BookInfo> {
    let client = cloud115_cookie_sessions()
        .lock()
        .unwrap()
        .get(&session)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("115 Cookie 会话不存在，请重新连接"))?;
    let origin = client.origin();
    let cache_ns = format!("115|{}|{}", origin, path);
    let strat = parse_strategy(&strategy);

    let progress = if strat != OpenStrategy::Stream {
        let p = Arc::new(DownloadProgress::new(0));
        cloud115_cookie_downloads()
            .lock()
            .unwrap()
            .insert(session, Arc::clone(&p));
        Some(p)
    } else {
        None
    };

    let book = {
        let client = Arc::clone(&client);
        let path = path.clone();
        tokio::task::spawn_blocking(move || -> Result<Box<dyn document::Document>> {
            let open_local =
                |local_path: std::path::PathBuf| -> Result<Box<dyn document::Document>> {
                    // 缓存目录里的文件名就是真实文件名（下载时按 info.name 落盘）。
                    let name = local_path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "file.cbz".to_string());
                    let src = crate::source::local::LocalFile::open(&local_path)?;
                    document::open_document(src, &name)
                };
            let open_stream =
                |client: Arc<Cloud115WebClient>| -> Result<Box<dyn document::Document>> {
                    let name = client.resolve_name(&path)?;
                    let info = client.downurl(&path)?;
                    let (supports, size) = client.probe(&info.url);
                    if !supports {
                        anyhow::bail!("115 直链不支持 Range，请改用整本下载策略");
                    }
                    let src =
                        cloud115_source::Cloud115WebFile::new(client, path.clone(), size, info.url);
                    document::open_document(src, &name)
                };
            match strat {
                OpenStrategy::Download => {
                    let local_path = client.download_to_raw_cache(&path, progress)?;
                    tracing::info!("115 整本已缓存: {}", local_path.display());
                    open_local(local_path)
                }
                OpenStrategy::Stream => {
                    // 已缓存时直接本地打开（pickcode 失效也能读），未缓存才走流式。
                    match cloud115_source::web_raw_cache_path(&client.origin(), &path) {
                        Some(local_path) => {
                            tracing::info!("115 命中缓存，直接本地打开: {}", local_path.display());
                            open_local(local_path)
                        }
                        None => open_stream(Arc::clone(&client)),
                    }
                }
                OpenStrategy::Auto => {
                    match cloud115_source::web_raw_cache_path(&client.origin(), &path) {
                        Some(local_path) => {
                            tracing::info!("115 命中缓存，直接本地打开: {}", local_path.display());
                            open_local(local_path)
                        }
                        None => match open_stream(Arc::clone(&client)) {
                            Ok(book) => {
                                tracing::info!("115 流式打开成功");
                                Ok(book)
                            }
                            Err(e) => {
                                tracing::warn!("115 流式失败，回退整本下载: {e}");
                                let local_path = client.download_to_raw_cache(&path, progress)?;
                                tracing::info!("115 整本已缓存: {}", local_path.display());
                                open_local(local_path)
                            }
                        },
                    }
                }
            }
        })
        .await??
    };

    if strat != OpenStrategy::Stream {
        cloud115_cookie_downloads().lock().unwrap().remove(&session);
    }
    Ok(register_book(book, &cache_ns))
}

/// 115 Cookie 下载进度（0.0~1.0，非下载中返回 1.0）。
pub fn cloud115_cookie_download_progress(session: u64) -> f64 {
    cloud115_cookie_downloads()
        .lock()
        .unwrap()
        .get(&session)
        .map(|p| p.fraction())
        .unwrap_or(1.0)
}

/// 115 Cookie 书籍是否已有 raw/ 本地缓存。
pub fn cloud115_cookie_has_raw_cache(session: u64, path: String) -> bool {
    let client = match cloud115_cookie_sessions()
        .lock()
        .unwrap()
        .get(&session)
        .cloned()
    {
        Some(c) => c,
        None => return false,
    };
    cloud115_source::web_raw_cache_path(&client.origin(), &path).is_some()
}

/// 115 Cookie 书籍封面（cover/ 磁盘缓存 → raw/ 本地缓存 → 流式解码）。
pub async fn cloud115_cookie_cover(
    session: u64,
    path: String,
    page: u32,
    width: u32,
    height: u32,
    crop: Option<CropRect>,
) -> Result<PageImage> {
    let client = cloud115_cookie_sessions()
        .lock()
        .unwrap()
        .get(&session)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("115 Cookie 会话不存在，请重新连接"))?;
    let origin = client.origin();
    let crop_tuple = crop.as_ref().map(|r| (r.x, r.y, r.w, r.h));
    let cache_lookup_path = cloud115_source::web_raw_cache_path(&origin, &path)
        .or_else(|| Some(std::path::PathBuf::from(&path)));
    if let Some(ref lookup) = cache_lookup_path {
        let lookup_str = lookup.to_string_lossy();
        if let Some((rgba, w, h)) =
            cache::cover_cache_read(&lookup_str, page, width, height, crop_tuple)
        {
            return Ok(PageImage {
                rgba,
                width: w,
                height: h,
            });
        }
    }
    let origin_clone = origin.clone();
    let path_clone = path.clone();
    let client_clone = Arc::clone(&client);
    let img = tokio::task::spawn_blocking(move || -> Result<crate::decode::DecodedImage> {
        let governor = crate::reader::blocking_request_governor();
        let _permit = governor.acquire(crate::reader::RequestPriority::Cover)?;
        let name = client_clone.resolve_name(&path_clone)?;
        if let Some(local_path) = cloud115_source::web_raw_cache_path(&origin_clone, &path_clone) {
            let src = crate::source::local::LocalFile::open(&local_path)?;
            let book = document::open_document(src, &name)?;
            let bytes = book.page_bytes(page)?;
            let crop = crop.map(|r| (r.x, r.y, r.w, r.h));
            return crate::decode::decode_cover(&bytes, width, height, crop);
        }
        let info = client_clone.downurl(&path_clone)?;
        let (supports, size) = client_clone.probe(&info.url);
        if !supports {
            anyhow::bail!("远程封面需要 Range 支持");
        }
        let src =
            cloud115_source::Cloud115WebFile::new(client_clone, path_clone.clone(), size, info.url);
        let book = document::open_document(src, &name)?;
        let bytes = book.page_bytes(page)?;
        let crop = crop.map(|r| (r.x, r.y, r.w, r.h));
        crate::decode::decode_cover(&bytes, width, height, crop)
    })
    .await??;
    let cache_write_path = cloud115_source::web_raw_cache_path(&origin, &path)
        .or_else(|| Some(std::path::PathBuf::from(&path)));
    if let Some(ref wp) = cache_write_path {
        let _ = cache::cover_cache_write(
            &wp.to_string_lossy(),
            page,
            width,
            height,
            crop_tuple,
            &img.rgba,
        );
    }
    Ok(PageImage {
        rgba: img.rgba,
        width: img.width,
        height: img.height,
    })
}

// ============================================================
// 夸克网盘书源（非官方 Web API，Cookie 认证）
// ============================================================

/// 夸克网盘会话信息。
pub struct QuarkSessionInfo {
    pub id: u64,
    pub root: String,
    /// "quark"
    pub capability_label: String,
    /// 会话内可能回写了 `__puus` 等续期 cookie；Dart 侧与 DB 不一致时回写。
    pub cookie: String,
}

/// 连接夸克网盘：`/config` + 根目录连通性测试，返回会话。
pub async fn quark_connect(cookie: String, root_id: String) -> Result<QuarkSessionInfo> {
    let (client, root) = tokio::task::spawn_blocking(move || -> Result<(QuarkClient, String)> {
        let client = QuarkClient::new(&cookie, &root_id)?;
        client.check()?; // /config + 首屏 list
        let root = client.root().to_string();
        Ok((client, root))
    })
    .await??;
    let id = next_id();
    let session_cookie = client.cookie();
    quark_sessions()
        .lock()
        .unwrap()
        .insert(id, Arc::new(client));
    Ok(QuarkSessionInfo {
        id,
        root,
        capability_label: "quark".to_string(),
        cookie: session_cookie,
    })
}

/// 断开夸克会话。
pub async fn quark_disconnect(id: u64) {
    let client = quark_sessions().lock().unwrap().remove(&id);
    if let Some(client) = client {
        let _ = tokio::task::spawn_blocking(move || drop(client)).await;
    }
}

/// 列出夸克目录（path 为文件夹 fid，根目录 `0`）。
pub async fn quark_list(session: u64, path: String) -> Result<Vec<DirEntry>> {
    let client = get_quark_session(session)?;
    let entries = tokio::task::spawn_blocking(move || client.list(&path)).await??;
    Ok(entries
        .into_iter()
        .map(|e| DirEntry {
            name: e.name,
            path: e.path,
            is_dir: e.is_dir,
            size: e.size,
            mtime: e.mtime,
        })
        .collect())
}

/// 打开夸克网盘上的书籍（path 为文件 fid，三态策略；格式探测走真实文件名）。
pub async fn open_quark_book(session: u64, path: String, strategy: String) -> Result<BookInfo> {
    let client = get_quark_session(session)?;
    let origin = client.origin();
    let cache_ns = format!("quark|{}|{}", origin, path);
    let strat = parse_strategy(&strategy);

    let progress = if strat != OpenStrategy::Stream {
        let p = Arc::new(DownloadProgress::new(0)); // 直链不带大小，下载响应后更新
        quark_downloads()
            .lock()
            .unwrap()
            .insert(session, Arc::clone(&p));
        Some(p)
    } else {
        None
    };

    let book = {
        let client = Arc::clone(&client);
        let path = path.clone();
        tokio::task::spawn_blocking(move || -> Result<Box<dyn document::Document>> {
            let open_local =
                |local_path: std::path::PathBuf| -> Result<Box<dyn document::Document>> {
                    // 缓存目录里的文件名即真实文件名（下载时按源文件名落盘）
                    let name = local_path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "file.cbz".to_string());
                    let src = crate::source::local::LocalFile::open(&local_path)?;
                    document::open_document(src, &name)
                };
            // 计时从闭包入口开始（只排除 spawn 开销），供 reader_diag 记录真实打开耗时。
            let started = std::time::Instant::now();
            let open_stream = |client: Arc<QuarkClient>| -> Result<Box<dyn document::Document>> {
                let name = client.resolve_name(&path)?;
                let info = client.downlink(&path)?;
                let (supports, size) = client.probe(&info.url);
                if !supports {
                    anyhow::bail!("夸克直链不支持 Range，请改用整本下载策略");
                }
                let src = quark_source::QuarkFile::new(client, path.clone(), size, info.url);
                document::open_document(src, &name)
            };
            match strat {
                OpenStrategy::Download => {
                    let local_path = client.download_to_raw_cache(&path, progress)?;
                    tracing::info!("夸克网盘整本已缓存: {}", local_path.display());
                    open_local(local_path)
                }
                OpenStrategy::Stream => {
                    // 缓存优先：已有 raw/ 本地缓存直接本地打开，不联网
                    match quark_source::raw_cache_path(&client.origin(), &path) {
                        Some(local_path) => {
                            tracing::info!("夸克命中缓存，直接本地打开: {}", local_path.display());
                            open_local(local_path)
                        }
                        None => open_stream(Arc::clone(&client)),
                    }
                }
                OpenStrategy::Auto => match quark_source::raw_cache_path(&client.origin(), &path) {
                    Some(local_path) => {
                        tracing::info!("夸克网盘命中缓存，直接本地打开: {}", local_path.display());
                        reader_diag(&format!(
                            "reader_open mode=raw-cache ms={} name={}",
                            started.elapsed().as_millis(),
                            file_stem(&path)
                        ));
                        open_local(local_path)
                    }
                    None => match open_stream(Arc::clone(&client)) {
                        Ok(book) => {
                            tracing::info!("夸克网盘流式打开成功");
                            reader_diag(&format!(
                                "reader_open mode=stream ms={} name={}",
                                started.elapsed().as_millis(),
                                file_stem(&path)
                            ));
                            Ok(book)
                        }
                        Err(e) => {
                            tracing::warn!("夸克网盘流式失败，回退整本下载: {e}");
                            let stream_ms = started.elapsed().as_millis();
                            let fallback_started = std::time::Instant::now();
                            let local_path = client.download_to_raw_cache(&path, progress)?;
                            let download_ms = fallback_started.elapsed().as_millis();
                            tracing::info!("夸克网盘整本已缓存: {}", local_path.display());
                            let book = open_local(local_path)?;
                            reader_diag(&format!(
                                "reader_open mode=fallback-download stream_ms={stream_ms} download_ms={download_ms} total_ms={} name={}",
                                started.elapsed().as_millis(),
                                file_stem(&path)
                            ));
                            Ok(book)
                        }
                    }
                },
            }
        })
        .await??
    };

    if strat != OpenStrategy::Stream {
        quark_downloads().lock().unwrap().remove(&session);
    }
    Ok(register_book(book, &cache_ns))
}

/// 夸克下载进度（0.0~1.0，非下载中返回 1.0）。
pub fn quark_download_progress(session: u64) -> f64 {
    quark_downloads()
        .lock()
        .unwrap()
        .get(&session)
        .map(|p| p.fraction())
        .unwrap_or(1.0)
}

/// 夸克书籍是否已有 raw/ 本地缓存。
pub fn quark_has_raw_cache(session: u64, path: String) -> bool {
    let client = match get_quark_session(session) {
        Ok(c) => c,
        Err(_) => return false,
    };
    quark_source::raw_cache_path(&client.origin(), &path).is_some()
}

/// 夸克书籍封面（cover/ 磁盘缓存 → raw/ 本地缓存 → 流式解码）。
pub async fn quark_cover(
    session: u64,
    path: String,
    page: u32,
    width: u32,
    height: u32,
    crop: Option<CropRect>,
) -> Result<PageImage> {
    let client = get_quark_session(session)?;
    let origin = client.origin();
    let crop_tuple = crop.as_ref().map(|r| (r.x, r.y, r.w, r.h));
    let cache_lookup_path = quark_source::raw_cache_path(&origin, &path)
        .or_else(|| Some(std::path::PathBuf::from(&path)));
    if let Some(ref lookup) = cache_lookup_path {
        let lookup_str = lookup.to_string_lossy();
        if let Some((rgba, w, h)) =
            cache::cover_cache_read(&lookup_str, page, width, height, crop_tuple)
        {
            return Ok(PageImage {
                rgba,
                width: w,
                height: h,
            });
        }
    }
    let origin_clone = origin.clone();
    let path_clone = path.clone();
    let client_clone = Arc::clone(&client);
    let img = tokio::task::spawn_blocking(move || -> Result<crate::decode::DecodedImage> {
        let name = client_clone.resolve_name(&path_clone)?;
        let governor = crate::reader::blocking_request_governor();
        let _permit = governor.acquire(crate::reader::RequestPriority::Cover)?;
        if let Some(local_path) = quark_source::raw_cache_path(&origin_clone, &path_clone) {
            let src = crate::source::local::LocalFile::open(&local_path)?;
            let book = document::open_document(src, &name)?;
            let bytes = book.page_bytes(page)?;
            let crop = crop.map(|r| (r.x, r.y, r.w, r.h));
            return crate::decode::decode_cover(&bytes, width, height, crop);
        }
        let info = client_clone.downlink(&path_clone)?;
        let (supports, size) = client_clone.probe(&info.url);
        if !supports {
            anyhow::bail!("远程封面需要 Range 支持");
        }
        let src = quark_source::QuarkFile::new(client_clone, path_clone.clone(), size, info.url);
        let book = document::open_document(src, &name)?;
        let bytes = book.page_bytes(page)?;
        let crop = crop.map(|r| (r.x, r.y, r.w, r.h));
        crate::decode::decode_cover(&bytes, width, height, crop)
    })
    .await??;
    let cache_write_path = quark_source::raw_cache_path(&origin, &path)
        .or_else(|| Some(std::path::PathBuf::from(&path)));
    if let Some(ref wp) = cache_write_path {
        let _ = cache::cover_cache_write(
            &wp.to_string_lossy(),
            page,
            width,
            height,
            crop_tuple,
            &img.rgba,
        );
    }
    Ok(PageImage {
        rgba: img.rgba,
        width: img.width,
        height: img.height,
    })
}

// ============================================================
// 移动云盘（139 网盘）书源（personal_new 私有网页 API，扫码登录）
// ============================================================

/// 移动云盘会话信息。
pub struct Mobile139SessionInfo {
    pub id: u64,
    pub root: String,
    /// "139"
    pub capability_label: String,
    /// 会话内可能已续期/回写的 Authorization；Dart 侧与 DB 不一致时回写。
    pub authorization: String,
}

/// 连接移动云盘：校验 Authorization + 根目录连通性测试，返回会话。
pub async fn mobile139_connect(
    authorization: String,
    root_id: String,
) -> Result<Mobile139SessionInfo> {
    let (client, root) = tokio::task::spawn_blocking(
        move || -> Result<(Mobile139Client, String)> {
            let client = Mobile139Client::new(&authorization, &root_id)?;
            client.check()?;
            let root = client.root().to_string();
            Ok((client, root))
        },
    )
    .await??;
    let id = next_id();
    let current_authorization = client.authorization();
    mobile139_sessions()
        .lock()
        .unwrap()
        .insert(id, Arc::new(client));
    Ok(Mobile139SessionInfo {
        id,
        root,
        capability_label: "139".to_string(),
        authorization: current_authorization,
    })
}

/// 断开移动云盘会话。
pub async fn mobile139_disconnect(id: u64) {
    let client = mobile139_sessions().lock().unwrap().remove(&id);
    if let Some(client) = client {
        let _ = tokio::task::spawn_blocking(move || drop(client)).await;
    }
}

/// 列出移动云盘目录（path 为文件夹 fileId，根目录 `/`）。
pub async fn mobile139_list(session: u64, path: String) -> Result<Vec<DirEntry>> {
    let client = get_mobile139_session(session)?;
    let entries = tokio::task::spawn_blocking(move || client.list(&path)).await??;
    Ok(entries
        .into_iter()
        .map(|e| DirEntry {
            name: e.name,
            path: e.path,
            is_dir: e.is_dir,
            size: e.size,
            mtime: e.mtime,
        })
        .collect())
}

/// 打开移动云盘上的书籍（path 为 fileId，三态策略；格式探测走真实文件名）。
pub async fn open_mobile139_book(
    session: u64,
    path: String,
    strategy: String,
) -> Result<BookInfo> {
    let client = get_mobile139_session(session)?;
    let origin = client.origin();
    let cache_ns = format!("139|{}|{}", origin, path);
    let strat = parse_strategy(&strategy);

    let progress = if strat != OpenStrategy::Stream {
        let p = Arc::new(DownloadProgress::new(0));
        mobile139_downloads()
            .lock()
            .unwrap()
            .insert(session, Arc::clone(&p));
        Some(p)
    } else {
        None
    };

    let book = {
        let client = Arc::clone(&client);
        let path = path.clone();
        tokio::task::spawn_blocking(move || -> Result<Box<dyn document::Document>> {
            let open_local =
                |local_path: std::path::PathBuf| -> Result<Box<dyn document::Document>> {
                    let name = local_path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "file.cbz".to_string());
                    let src = crate::source::local::LocalFile::open(&local_path)?;
                    document::open_document(src, &name)
                };
            let started = std::time::Instant::now();
            let open_stream = |client: Arc<Mobile139Client>| -> Result<Box<dyn document::Document>> {
                let name = client.resolve_name(&path)?;
                let info = client.downlink(&path)?;
                let (supports, size) = client.probe(&info.url);
                if !supports {
                    anyhow::bail!("移动云盘直链不支持 Range，请改用整本下载策略");
                }
                let src = mobile139_source::Mobile139File::new(
                    client,
                    path.clone(),
                    size,
                    info.url,
                );
                document::open_document(src, &name)
            };
            match strat {
                OpenStrategy::Download => {
                    let local_path = client.download_to_raw_cache(&path, progress)?;
                    tracing::info!("移动云盘整本已缓存: {}", local_path.display());
                    open_local(local_path)
                }
                OpenStrategy::Stream => {
                    match mobile139_source::raw_cache_path(&client.origin(), &path) {
                        Some(local_path) => {
                            tracing::info!(
                                "移动云盘命中缓存，直接本地打开: {}",
                                local_path.display()
                            );
                            open_local(local_path)
                        }
                        None => open_stream(Arc::clone(&client)),
                    }
                }
                OpenStrategy::Auto => {
                    match mobile139_source::raw_cache_path(&client.origin(), &path) {
                        Some(local_path) => {
                            tracing::info!(
                                "移动云盘命中缓存，直接本地打开: {}",
                                local_path.display()
                            );
                            reader_diag(&format!(
                                "reader_open mode=raw-cache ms={} name={}",
                                started.elapsed().as_millis(),
                                file_stem(&path)
                            ));
                            open_local(local_path)
                        }
                        None => match open_stream(Arc::clone(&client)) {
                            Ok(book) => {
                                tracing::info!("移动云盘流式打开成功");
                                reader_diag(&format!(
                                    "reader_open mode=stream ms={} name={}",
                                    started.elapsed().as_millis(),
                                    file_stem(&path)
                                ));
                                Ok(book)
                            }
                            Err(e) => {
                                tracing::warn!("移动云盘流式失败，回退整本下载: {e}");
                                let stream_ms = started.elapsed().as_millis();
                                let fallback_started = std::time::Instant::now();
                                let local_path =
                                    client.download_to_raw_cache(&path, progress)?;
                                let download_ms = fallback_started.elapsed().as_millis();
                                tracing::info!(
                                    "移动云盘整本已缓存: {}",
                                    local_path.display()
                                );
                                let book = open_local(local_path)?;
                                reader_diag(&format!(
                                    "reader_open mode=fallback-download stream_ms={stream_ms} download_ms={download_ms} total_ms={} name={}",
                                    started.elapsed().as_millis(),
                                    file_stem(&path)
                                ));
                                Ok(book)
                            }
                        },
                    }
                }
            }
        })
        .await??
    };

    if strat != OpenStrategy::Stream {
        mobile139_downloads().lock().unwrap().remove(&session);
    }
    Ok(register_book(book, &cache_ns))
}

/// 移动云盘下载进度（0.0~1.0，非下载中返回 1.0）。
pub fn mobile139_download_progress(session: u64) -> f64 {
    mobile139_downloads()
        .lock()
        .unwrap()
        .get(&session)
        .map(|p| p.fraction())
        .unwrap_or(1.0)
}

/// 移动云盘书籍是否已有 raw/ 本地缓存。
pub fn mobile139_has_raw_cache(session: u64, path: String) -> bool {
    let client = match get_mobile139_session(session) {
        Ok(c) => c,
        Err(_) => return false,
    };
    mobile139_source::raw_cache_path(&client.origin(), &path).is_some()
}

/// 移动云盘书籍封面（cover/ 磁盘缓存 → raw/ 本地缓存 → 流式解码）。
pub async fn mobile139_cover(
    session: u64,
    path: String,
    page: u32,
    width: u32,
    height: u32,
    crop: Option<CropRect>,
) -> Result<PageImage> {
    let client = get_mobile139_session(session)?;
    let origin = client.origin();
    let crop_tuple = crop.as_ref().map(|r| (r.x, r.y, r.w, r.h));
    let cache_lookup_path = mobile139_source::raw_cache_path(&origin, &path)
        .or_else(|| Some(std::path::PathBuf::from(&path)));
    if let Some(ref lookup) = cache_lookup_path {
        let lookup_str = lookup.to_string_lossy();
        if let Some((rgba, w, h)) =
            cache::cover_cache_read(&lookup_str, page, width, height, crop_tuple)
        {
            return Ok(PageImage {
                rgba,
                width: w,
                height: h,
            });
        }
    }
    let origin_clone = origin.clone();
    let path_clone = path.clone();
    let client_clone = Arc::clone(&client);
    let img = tokio::task::spawn_blocking(move || -> Result<crate::decode::DecodedImage> {
        let name = client_clone.resolve_name(&path_clone)?;
        let governor = crate::reader::blocking_request_governor();
        let _permit = governor.acquire(crate::reader::RequestPriority::Cover)?;
        if let Some(local_path) =
            mobile139_source::raw_cache_path(&origin_clone, &path_clone)
        {
            let src = crate::source::local::LocalFile::open(&local_path)?;
            let book = document::open_document(src, &name)?;
            let bytes = book.page_bytes(page)?;
            let crop = crop.map(|r| (r.x, r.y, r.w, r.h));
            return crate::decode::decode_cover(&bytes, width, height, crop);
        }
        let info = client_clone.downlink(&path_clone)?;
        let (supports, size) = client_clone.probe(&info.url);
        if !supports {
            anyhow::bail!("远程封面需要 Range 支持");
        }
        let src = mobile139_source::Mobile139File::new(
            client_clone,
            path_clone.clone(),
            size,
            info.url,
        );
        let book = document::open_document(src, &name)?;
        let bytes = book.page_bytes(page)?;
        let crop = crop.map(|r| (r.x, r.y, r.w, r.h));
        crate::decode::decode_cover(&bytes, width, height, crop)
    })
    .await??;
    let cache_write_path = mobile139_source::raw_cache_path(&origin, &path)
        .or_else(|| Some(std::path::PathBuf::from(&path)));
    if let Some(ref wp) = cache_write_path {
        let _ = cache::cover_cache_write(
            &wp.to_string_lossy(),
            page,
            width,
            height,
            crop_tuple,
            &img.rgba,
        );
    }
    Ok(PageImage {
        rgba: img.rgba,
        width: img.width,
        height: img.height,
    })
}

/// 生成 WebDAV 书籍封面缩略图(取第 page 页,等比缩放 + 中心裁剪到 w×h)。
/// 封面结果写入磁盘缓存（cover/）供后续秒开。
/// 优先走磁盘缓存 → raw/ 本地缓存 → HTTP Range 流式。
/// P1-D-2：legacy 封面缓存的**纯本地**查找身份。
///
/// Dart 只传它本来就在用的 logical source fields —— **不得**传 origin / endpoint /
/// raw path / cache key / hash。`kind` 取值与仓库既有的
/// `open_cached_remote_book(kind, ..)` 保持一致：
/// `"webdav" | "sftp" | "baidu" | "115" | "115web" | "quark" | "139"`。
pub struct LegacyCoverLocalLookupDto {
    pub kind: String,
    /// WebDAV：书源 URL（authority 由 production 构造函数派生的 origin 决定）。
    pub url: String,
    /// SFTP：logical host / port。
    pub host: String,
    pub port: u32,
    /// Baidu：app_key（client_id）与 root。
    pub app_key: String,
    /// 115 app：app_id 与 root_id。
    pub app_id: String,
    pub root_id: String,
    /// Baidu / 115-web / Quark 的 root（语义随 kind 而定）。
    pub root: String,
    pub logical_path: String,
    pub page: u32,
    pub width: u32,
    pub height: u32,
    pub crop: Option<CropRect>,
}

/// 由 durable logical fields 派生 cache authority（**不触网、不建 session**）。
///
/// 每个分支都复用该 provider **现有的不触网构造函数 / 纯 helper**，
/// 不复制任何 authority 算法（SFTP 走共享 `endpoint_for`）。
fn legacy_cover_authority(lookup: &LegacyCoverLocalLookupDto) -> Option<String> {
    use crate::source::baidu::BaiduClient;
    use crate::source::cloud115::{Cloud115Client, Cloud115WebClient};
    use crate::source::quark::QuarkClient;
    use crate::source::webdav::WebDavClient;
    match lookup.kind.as_str() {
        "webdav" => WebDavClient::new(&lookup.url, "", "")
            .ok()
            .map(|(client, _)| client.origin().to_string()),
        "sftp" => Some(crate::source::sftp::endpoint_for(
            &lookup.host,
            u16::try_from(lookup.port).unwrap_or(22),
        )),
        "smb" => {
            let share = lookup.logical_path.split('/').next().unwrap_or_default();
            crate::source::smb::endpoint_for(
                &lookup.host,
                u16::try_from(lookup.port).unwrap_or(445),
                share,
            )
            .ok()
        }
        "baidu" => BaiduClient::new(&lookup.app_key, "", "", &lookup.root)
            .ok()
            .map(|client| client.origin()),
        "115" => Cloud115Client::new(&lookup.app_id, "", &lookup.root_id)
            .ok()
            .map(|client| client.origin()),
        "115web" => Cloud115WebClient::new("", &lookup.root)
            .ok()
            .map(|client| client.origin()),
        "quark" => QuarkClient::new("", &lookup.root)
            .ok()
            .map(|client| client.origin()),
        "139" => Some(crate::source::mobile139::origin_for_root(&lookup.root)),
        _ => None,
    }
}

/// **纯本地 cover 缓存查找**（P1-D-2）。
///
/// 硬契约：不建 session、不连接、不刷新凭据、不访问 provider、不建 job、不 wake worker、
/// 不 scan、不改 retry、不改任何 durable cover state。只做：
/// `logical fields → authority → current key → (可恢复时) alternate historical key → cover_cache_read`。
///
/// 双历史 key 规则（冻结）：
/// * **Family 1**（webdav / smb / sftp / baidu / 115）：raw 当前存在 → current = 实际 raw path，
///   alternate = logical path；raw 当前不存在 → current = logical path，
///   alternate = **确定性候选 raw path**（由 production 算法精确重建，故历史 raw-key cover 仍可读）。
/// * **Family 2**（115web / quark）：raw 当前存在 → current = 扫描出的实际 raw path，
///   alternate = logical path；raw 当前不存在 → current = logical path，**alternate = 无**，
///   直接 clean miss —— 因为文件名来自 provider 网络响应且从未持久化，
///   历史 raw-key cover 属**已证明不可恢复**状态（禁止猜测补齐）。
pub fn read_legacy_cover_local(lookup: LegacyCoverLocalLookupDto) -> Option<PageImage> {
    use std::path::PathBuf;
    let authority = legacy_cover_authority(&lookup)?;
    let logical = lookup.logical_path.as_str();
    let crop = lookup
        .crop
        .as_ref()
        .map(|rect| (rect.x, rect.y, rect.w, rect.h));

    let logical_path_buf = PathBuf::from(logical);
    let (current, alternate): (PathBuf, Option<PathBuf>) = match lookup.kind.as_str() {
        // Family 2：无文件级候选（目录虽确定，但文件名不可推导）。
        "115web" => match crate::source::cloud115::web_raw_cache_path(&authority, logical) {
            Some(raw) => (raw, Some(logical_path_buf)),
            None => (logical_path_buf, None),
        },
        "quark" => match crate::source::quark::raw_cache_path(&authority, logical) {
            Some(raw) => (raw, Some(logical_path_buf)),
            None => (logical_path_buf, None),
        },
        "139" => match crate::source::mobile139::raw_cache_path(&authority, logical) {
            Some(raw) => (raw, Some(logical_path_buf)),
            None => (logical_path_buf, None),
        },
        // Family 1：raw 缺失时可由 production 算法精确重建历史 raw path。
        "webdav" => {
            let raw = crate::source::webdav::raw_cache_path(&authority, logical);
            match raw {
                Some(raw) => (raw, Some(logical_path_buf)),
                None => (
                    logical_path_buf,
                    Some(crate::source::webdav::raw_cache_candidate_path(
                        &authority, logical,
                    )),
                ),
            }
        }
        "smb" => {
            let raw = crate::source::smb::raw_cache_path(&authority, logical);
            match raw {
                Some(raw) => (raw, Some(logical_path_buf)),
                None => (
                    logical_path_buf,
                    Some(crate::source::smb::raw_cache_candidate_path(
                        &authority, logical,
                    )),
                ),
            }
        }
        "sftp" => {
            let raw = crate::source::sftp::raw_cache_path(&authority, logical);
            match raw {
                Some(raw) => (raw, Some(logical_path_buf)),
                None => (
                    logical_path_buf,
                    Some(crate::source::sftp::raw_cache_candidate_path(
                        &authority, logical,
                    )),
                ),
            }
        }
        "baidu" => {
            let raw = crate::source::baidu::raw_cache_path(&authority, logical);
            match raw {
                Some(raw) => (raw, Some(logical_path_buf)),
                None => (
                    logical_path_buf,
                    Some(crate::source::baidu::raw_cache_candidate_path(
                        &authority, logical,
                    )),
                ),
            }
        }
        "115" => {
            let raw = crate::source::cloud115::raw_cache_path(&authority, logical);
            match raw {
                Some(raw) => (raw, Some(logical_path_buf)),
                None => (
                    logical_path_buf,
                    Some(crate::source::cloud115::raw_cache_candidate_path(
                        &authority, logical,
                    )),
                ),
            }
        }
        _ => return None,
    };

    if let Some((rgba, width, height)) = crate::cache::cover_cache_read(
        &current.to_string_lossy(),
        lookup.page,
        lookup.width,
        lookup.height,
        crop,
    ) {
        return Some(PageImage {
            rgba,
            width,
            height,
        });
    }
    if let Some(alternate) = alternate {
        if let Some((rgba, width, height)) = crate::cache::cover_cache_read(
            &alternate.to_string_lossy(),
            lookup.page,
            lookup.width,
            lookup.height,
            crop,
        ) {
            return Some(PageImage {
                rgba,
                width,
                height,
            });
        }
    }
    // clean miss：**绝不** fallback 到 provider（网络回退属上层 Flutter control flow）。
    None
}

pub async fn webdav_cover(
    session: u64,
    path: String,
    page: u32,
    width: u32,
    height: u32,
    crop: Option<CropRect>,
) -> Result<PageImage> {
    let client = get_session(session)?;
    let origin = client.origin().to_string();
    let crop_tuple = crop.as_ref().map(|r| (r.x, r.y, r.w, r.h));
    // 先查磁盘缓存
    let cache_lookup_path =
        webdav::raw_cache_path(&origin, &path).or_else(|| Some(std::path::PathBuf::from(&path)));
    if let Some(ref lookup) = cache_lookup_path {
        let lookup_str = lookup.to_string_lossy();
        if let Some((rgba, w, h)) =
            cache::cover_cache_read(&lookup_str, page, width, height, crop_tuple)
        {
            return Ok(PageImage {
                rgba,
                width: w,
                height: h,
            });
        }
    }
    let origin_clone = origin.clone();
    let path_clone = path.clone();
    let client_clone = Arc::clone(&client);
    let img = tokio::task::spawn_blocking(move || -> Result<crate::decode::DecodedImage> {
        // 先尝试 raw/ 本地缓存(已下载过的漫画直接本地秒出)
        let governor = crate::reader::blocking_request_governor();
        let _permit = governor.acquire(crate::reader::RequestPriority::Cover)?;
        if let Some(local_path) = webdav::raw_cache_path(&origin_clone, &path_clone) {
            let src = crate::source::local::LocalFile::open(&local_path)?;
            let book = document::open_document(src, &path_clone)?;
            let bytes = book.page_bytes(page)?;
            let crop = crop.map(|r| (r.x, r.y, r.w, r.h));
            return crate::decode::decode_cover(&bytes, width, height, crop);
        }
        // 未下载: 走 HTTP Range 流式
        let len = client_clone.file_size(&path_clone)?;
        let src = WebDavFile::new(client_clone, path_clone.clone(), len);
        let book = document::open_document(src, &path_clone)?;
        let bytes = book.page_bytes(page)?;
        let crop = crop.map(|r| (r.x, r.y, r.w, r.h));
        crate::decode::decode_cover(&bytes, width, height, crop)
    })
    .await??;
    // 写入磁盘缓存
    let cache_write_path =
        webdav::raw_cache_path(&origin, &path).or_else(|| Some(std::path::PathBuf::from(&path)));
    if let Some(ref wp) = cache_write_path {
        let _ = cache::cover_cache_write(
            &wp.to_string_lossy(),
            page,
            width,
            height,
            crop_tuple,
            &img.rgba,
        );
    }
    Ok(PageImage {
        rgba: img.rgba,
        width: img.width,
        height: img.height,
    })
}

// ============================================================
// 百度网盘书源（官方开放平台 API）
// ============================================================

/// 百度 token 对（授权码换 token / 刷新结果）。
#[derive(Debug, Clone, serde::Serialize)]
pub struct BaiduTokenPair {
    pub access_token: String,
    pub refresh_token: String,
}

/// 百度会话信息。
pub struct BaiduSessionInfo {
    pub id: u64,
    pub root: String,
    pub capability_label: String,
    /// 刷新后的 refresh_token（Dart 回写 DB）。
    pub refresh_token: String,
}

/// 构造百度 OAuth 授权链接（浏览器打开，redirect_uri=oob）。
pub fn baidu_auth_url(app_key: String) -> String {
    baidu_source::auth_url(&app_key)
}

/// 授权码换 token（不建会话）。
pub async fn baidu_exchange_code(
    app_key: String,
    client_secret: String,
    code: String,
) -> Result<BaiduTokenPair> {
    let pair = tokio::task::spawn_blocking(move || {
        baidu_source::exchange_code(&app_key, &client_secret, &code)
    })
    .await??;
    Ok(BaiduTokenPair {
        access_token: pair.access_token,
        refresh_token: pair.refresh_token,
    })
}

/// 连接百度网盘：刷新/校验 token + 连通性测试，返回会话与最新 refresh_token。
pub async fn baidu_connect(
    refresh_token: String,
    app_key: String,
    client_secret: String,
    root: String,
) -> Result<BaiduSessionInfo> {
    let (client, new_rt, root) =
        tokio::task::spawn_blocking(move || -> Result<(BaiduClient, String, String)> {
            let client = BaiduClient::new(&app_key, &client_secret, &refresh_token, &root)?;
            let pair = client.refresh()?;
            client.list(client.root())?; // 连通性测试
            let root = client.root().to_string();
            Ok((client, pair.refresh_token, root))
        })
        .await??;
    let id = next_id();
    baidu_sessions()
        .lock()
        .unwrap()
        .insert(id, Arc::new(client));
    Ok(BaiduSessionInfo {
        id,
        root,
        capability_label: "baidu".to_string(),
        refresh_token: new_rt,
    })
}

/// 断开百度会话。
pub async fn baidu_disconnect(id: u64) {
    let client = baidu_sessions().lock().unwrap().remove(&id);
    if let Some(client) = client {
        let _ = tokio::task::spawn_blocking(move || drop(client)).await;
    }
}

/// 列出百度网盘目录（按路径）。
pub async fn baidu_list(session: u64, path: String) -> Result<Vec<DirEntry>> {
    let client = get_baidu_session(session)?;
    let entries = tokio::task::spawn_blocking(move || client.list(&path)).await??;
    Ok(entries
        .into_iter()
        .map(|e| DirEntry {
            name: e.name,
            path: e.path,
            is_dir: e.is_dir,
            size: e.size,
            mtime: e.mtime,
        })
        .collect())
}

/// 打开百度网盘上的书籍（三态策略，镜像 open_webdav_book）。
pub async fn open_baidu_book(session: u64, path: String, strategy: String) -> Result<BookInfo> {
    let client = get_baidu_session(session)?;
    let origin = client.origin();
    let cache_ns = format!("baidu|{}|{}", origin, path);
    let strat = parse_strategy(&strategy);

    let progress = if strat != OpenStrategy::Stream {
        let (client, path) = (Arc::clone(&client), path.clone());
        let size =
            tokio::task::spawn_blocking(move || client.dlink(&path).map(|(_, s)| s)).await??;
        let p = Arc::new(DownloadProgress::new(size));
        baidu_downloads()
            .lock()
            .unwrap()
            .insert(session, Arc::clone(&p));
        Some(p)
    } else {
        None
    };

    let book = {
        let client = Arc::clone(&client);
        let path = path.clone();
        tokio::task::spawn_blocking(move || -> Result<Box<dyn document::Document>> {
            let open_local =
                |local_path: std::path::PathBuf| -> Result<Box<dyn document::Document>> {
                    let src = crate::source::local::LocalFile::open(&local_path)?;
                    document::open_document(src, &path)
                };
            let open_stream = |client: Arc<BaiduClient>| -> Result<Box<dyn document::Document>> {
                let (link, size) = client.dlink(&path)?;
                if client.probe_range(&link) {
                    let src = baidu_source::BaiduFile::new(client, path.clone(), size, link);
                    document::open_document(src, &path)
                } else {
                    // 不支持 Range：整本下载后本地读
                    let local_path = client.download_to_raw_cache(&path, None)?;
                    open_local(local_path)
                }
            };
            match strat {
                OpenStrategy::Download => {
                    let local_path = client.download_to_raw_cache(&path, progress)?;
                    tracing::info!("百度网盘整本已缓存: {}", local_path.display());
                    open_local(local_path)
                }
                OpenStrategy::Stream => {
                    // 缓存优先：已有 raw/ 本地缓存直接本地打开，不联网
                    match baidu_source::raw_cache_path(&client.origin(), &path) {
                        Some(local_path) => {
                            tracing::info!(
                                "百度网盘命中缓存，直接本地打开: {}",
                                local_path.display()
                            );
                            open_local(local_path)
                        }
                        None => open_stream(Arc::clone(&client)),
                    }
                }
                OpenStrategy::Auto => match baidu_source::raw_cache_path(&client.origin(), &path) {
                    Some(local_path) => {
                        tracing::info!("百度网盘命中缓存，直接本地打开: {}", local_path.display());
                        open_local(local_path)
                    }
                    None => match open_stream(Arc::clone(&client)) {
                        Ok(book) => {
                            tracing::info!("百度网盘流式打开成功");
                            Ok(book)
                        }
                        Err(e) => {
                            tracing::warn!("百度网盘流式失败，回退整本下载: {e}");
                            let local_path = client.download_to_raw_cache(&path, progress)?;
                            tracing::info!("百度网盘整本已缓存: {}", local_path.display());
                            open_local(local_path)
                        }
                    },
                },
            }
        })
        .await??
    };

    if strat != OpenStrategy::Stream {
        baidu_downloads().lock().unwrap().remove(&session);
    }
    Ok(register_book(book, &cache_ns))
}

/// 百度下载进度（0.0~1.0，非下载中返回 1.0）。
pub fn baidu_download_progress(session: u64) -> f64 {
    baidu_downloads()
        .lock()
        .unwrap()
        .get(&session)
        .map(|p| p.fraction())
        .unwrap_or(1.0)
}

/// 百度书籍是否已有 raw/ 本地缓存。
pub fn baidu_has_raw_cache(session: u64, path: String) -> bool {
    let client = match get_baidu_session(session) {
        Ok(c) => c,
        Err(_) => return false,
    };
    baidu_source::raw_cache_path(&client.origin(), &path).is_some()
}

/// 百度书籍封面（cover/ 磁盘缓存 → raw/ 本地缓存 → 流式解码）。
pub async fn baidu_cover(
    session: u64,
    path: String,
    page: u32,
    width: u32,
    height: u32,
    crop: Option<CropRect>,
) -> Result<PageImage> {
    let client = get_baidu_session(session)?;
    let origin = client.origin();
    let crop_tuple = crop.as_ref().map(|r| (r.x, r.y, r.w, r.h));
    let cache_lookup_path = baidu_source::raw_cache_path(&origin, &path)
        .or_else(|| Some(std::path::PathBuf::from(&path)));
    if let Some(ref lookup) = cache_lookup_path {
        let lookup_str = lookup.to_string_lossy();
        if let Some((rgba, w, h)) =
            cache::cover_cache_read(&lookup_str, page, width, height, crop_tuple)
        {
            return Ok(PageImage {
                rgba,
                width: w,
                height: h,
            });
        }
    }
    let origin_clone = origin.clone();
    let path_clone = path.clone();
    let client_clone = Arc::clone(&client);
    let img = tokio::task::spawn_blocking(move || -> Result<crate::decode::DecodedImage> {
        let governor = crate::reader::blocking_request_governor();
        let _permit = governor.acquire(crate::reader::RequestPriority::Cover)?;
        if let Some(local_path) = baidu_source::raw_cache_path(&origin_clone, &path_clone) {
            let src = crate::source::local::LocalFile::open(&local_path)?;
            let book = document::open_document(src, &path_clone)?;
            let bytes = book.page_bytes(page)?;
            let crop = crop.map(|r| (r.x, r.y, r.w, r.h));
            return crate::decode::decode_cover(&bytes, width, height, crop);
        }
        let (link, size) = client_clone.dlink(&path_clone)?;
        if !client_clone.probe_range(&link) {
            anyhow::bail!("远程封面需要 Range 支持");
        }
        let src = baidu_source::BaiduFile::new(client_clone, path_clone.clone(), size, link);
        let book = document::open_document(src, &path_clone)?;
        let bytes = book.page_bytes(page)?;
        let crop = crop.map(|r| (r.x, r.y, r.w, r.h));
        crate::decode::decode_cover(&bytes, width, height, crop)
    })
    .await??;
    let cache_write_path = baidu_source::raw_cache_path(&origin, &path)
        .or_else(|| Some(std::path::PathBuf::from(&path)));
    if let Some(ref wp) = cache_write_path {
        let _ = cache::cover_cache_write(
            &wp.to_string_lossy(),
            page,
            width,
            height,
            crop_tuple,
            &img.rgba,
        );
    }
    Ok(PageImage {
        rgba: img.rgba,
        width: img.width,
        height: img.height,
    })
}

// ============================================================
// 115 网盘书源（官方开放平台 API）
// ============================================================

/// 115 扫码授权二维码载荷。
#[derive(Debug, Clone, serde::Serialize)]
pub struct Cloud115QrPayload {
    pub uid: String,
    pub time: i64,
    pub sign: String,
    pub qrcode: String,
}

/// 115 扫码轮询结果。
#[derive(Debug, Clone, serde::Serialize)]
pub struct Cloud115QrPollResult {
    pub status: i32,
    pub access_token: Option<String>,
    pub refresh_token: Option<String>,
}

/// 115 会话信息。
pub struct Cloud115SessionInfo {
    pub id: u64,
    pub root: String,
    pub capability_label: String,
    /// 刷新后的 refresh_token（Dart 回写 DB）。
    pub refresh_token: String,
}

/// 开始 115 设备码授权（Dart 渲染二维码）。
pub async fn cloud115_qr_start(app_id: String) -> Result<Cloud115QrPayload> {
    let p = tokio::task::spawn_blocking(move || cloud115_source::qr_start(&app_id)).await??;
    Ok(Cloud115QrPayload {
        uid: p.uid,
        time: p.time,
        sign: p.sign,
        qrcode: p.qrcode,
    })
}

/// 轮询 115 扫码状态；status=2 返回 token。
pub async fn cloud115_qr_poll(
    uid: String,
    time: i64,
    sign: String,
) -> Result<Cloud115QrPollResult> {
    let r =
        tokio::task::spawn_blocking(move || cloud115_source::qr_poll(&uid, time, &sign)).await??;
    Ok(Cloud115QrPollResult {
        status: r.status,
        access_token: r.access_token,
        refresh_token: r.refresh_token,
    })
}

/// 连接 115 网盘：刷新/校验 token + 连通性测试，返回会话与最新 refresh_token。
pub async fn cloud115_connect(
    refresh_token: String,
    app_id: String,
    root_id: String,
) -> Result<Cloud115SessionInfo> {
    let (client, new_rt, root) =
        tokio::task::spawn_blocking(move || -> Result<(Cloud115Client, String, String)> {
            let client = Cloud115Client::new(&app_id, &refresh_token, &root_id)?;
            let (_, rt) = client.refresh()?;
            client.user_info()?; // 连通性测试
            let root = client.root_id().to_string();
            Ok((client, rt, root))
        })
        .await??;
    let id = next_id();
    cloud115_sessions()
        .lock()
        .unwrap()
        .insert(id, Arc::new(client));
    Ok(Cloud115SessionInfo {
        id,
        root,
        capability_label: "115".to_string(),
        refresh_token: new_rt,
    })
}

/// 断开 115 会话。
pub async fn cloud115_disconnect(id: u64) {
    let client = cloud115_sessions().lock().unwrap().remove(&id);
    if let Some(client) = client {
        let _ = tokio::task::spawn_blocking(move || drop(client)).await;
    }
}

/// 列出 115 目录（path 为文件夹 ID）。
pub async fn cloud115_list(session: u64, path: String) -> Result<Vec<DirEntry>> {
    let client = get_cloud115_session(session)?;
    let entries = tokio::task::spawn_blocking(move || client.list(&path)).await??;
    Ok(entries
        .into_iter()
        .map(|e| DirEntry {
            name: e.name,
            path: e.path,
            is_dir: e.is_dir,
            size: e.size,
            mtime: e.mtime,
        })
        .collect())
}

/// 打开 115 上的书籍（path 为文件提取码，三态策略）。
pub async fn open_cloud115_book(session: u64, path: String, strategy: String) -> Result<BookInfo> {
    let client = get_cloud115_session(session)?;
    let origin = client.origin();
    let cache_ns = format!("115|{}|{}", origin, path);
    let strat = parse_strategy(&strategy);

    let progress = if strat != OpenStrategy::Stream {
        let p = Arc::new(DownloadProgress::new(0)); // 115 直链不带大小，下载响应后更新
        cloud115_downloads()
            .lock()
            .unwrap()
            .insert(session, Arc::clone(&p));
        Some(p)
    } else {
        None
    };

    let book = {
        let client = Arc::clone(&client);
        let path = path.clone();
        tokio::task::spawn_blocking(move || -> Result<Box<dyn document::Document>> {
            let open_local =
                |local_path: std::path::PathBuf| -> Result<Box<dyn document::Document>> {
                    let src = crate::source::local::LocalFile::open(&local_path)?;
                    document::open_document(src, &path)
                };
            let open_stream = |client: Arc<Cloud115Client>| -> Result<Box<dyn document::Document>> {
                let (url, _) = client.downurl(&path)?;
                let size = client
                    .probe_size(&url)
                    .ok_or_else(|| anyhow::anyhow!("115 直链不支持 Range，请改用整本下载策略"))?;
                let src = cloud115_source::Cloud115File::new(client, path.clone(), size, url);
                document::open_document(src, &path)
            };
            match strat {
                OpenStrategy::Download => {
                    let local_path = client.download_to_raw_cache(&path, &path, progress)?;
                    tracing::info!("115 整本已缓存: {}", local_path.display());
                    open_local(local_path)
                }
                OpenStrategy::Stream => {
                    // 缓存优先：已有 raw/ 本地缓存直接本地打开，不联网
                    match cloud115_source::raw_cache_path(&client.origin(), &path) {
                        Some(local_path) => {
                            tracing::info!("115 命中缓存，直接本地打开: {}", local_path.display());
                            open_local(local_path)
                        }
                        None => open_stream(Arc::clone(&client)),
                    }
                }
                OpenStrategy::Auto => match client.download_to_raw_cache(&path, &path, progress) {
                    Ok(local_path) => {
                        tracing::info!("115 整本已缓存: {}", local_path.display());
                        open_local(local_path)
                    }
                    Err(e) => {
                        tracing::warn!("115 整本下载失败，回退流式: {e}");
                        open_stream(Arc::clone(&client))
                    }
                },
            }
        })
        .await??
    };

    if strat != OpenStrategy::Stream {
        cloud115_downloads().lock().unwrap().remove(&session);
    }
    Ok(register_book(book, &cache_ns))
}

/// 115 下载进度（0.0~1.0，非下载中返回 1.0）。
pub fn cloud115_download_progress(session: u64) -> f64 {
    cloud115_downloads()
        .lock()
        .unwrap()
        .get(&session)
        .map(|p| p.fraction())
        .unwrap_or(1.0)
}

/// 115 书籍是否已有 raw/ 本地缓存。
pub fn cloud115_has_raw_cache(session: u64, path: String) -> bool {
    let client = match get_cloud115_session(session) {
        Ok(c) => c,
        Err(_) => return false,
    };
    cloud115_source::raw_cache_path(&client.origin(), &path).is_some()
}

/// 115 书籍封面（cover/ 磁盘缓存 → raw/ 本地缓存 → 流式解码）。
pub async fn cloud115_cover(
    session: u64,
    path: String,
    page: u32,
    width: u32,
    height: u32,
    crop: Option<CropRect>,
) -> Result<PageImage> {
    let client = get_cloud115_session(session)?;
    let origin = client.origin();
    let crop_tuple = crop.as_ref().map(|r| (r.x, r.y, r.w, r.h));
    let cache_lookup_path = cloud115_source::raw_cache_path(&origin, &path)
        .or_else(|| Some(std::path::PathBuf::from(&path)));
    if let Some(ref lookup) = cache_lookup_path {
        let lookup_str = lookup.to_string_lossy();
        if let Some((rgba, w, h)) =
            cache::cover_cache_read(&lookup_str, page, width, height, crop_tuple)
        {
            return Ok(PageImage {
                rgba,
                width: w,
                height: h,
            });
        }
    }
    let origin_clone = origin.clone();
    let path_clone = path.clone();
    let client_clone = Arc::clone(&client);
    let img = tokio::task::spawn_blocking(move || -> Result<crate::decode::DecodedImage> {
        let governor = crate::reader::blocking_request_governor();
        let _permit = governor.acquire(crate::reader::RequestPriority::Cover)?;
        if let Some(local_path) = cloud115_source::raw_cache_path(&origin_clone, &path_clone) {
            let src = crate::source::local::LocalFile::open(&local_path)?;
            let book = document::open_document(src, &path_clone)?;
            let bytes = book.page_bytes(page)?;
            let crop = crop.map(|r| (r.x, r.y, r.w, r.h));
            return crate::decode::decode_cover(&bytes, width, height, crop);
        }
        let (url, _) = client_clone.downurl(&path_clone)?;
        let size = match client_clone.probe_size(&url) {
            Some(s) => s,
            None => anyhow::bail!("远程封面需要 Range 支持"),
        };
        let src = cloud115_source::Cloud115File::new(client_clone, path_clone.clone(), size, url);
        let book = document::open_document(src, &path_clone)?;
        let bytes = book.page_bytes(page)?;
        let crop = crop.map(|r| (r.x, r.y, r.w, r.h));
        crate::decode::decode_cover(&bytes, width, height, crop)
    })
    .await??;
    let cache_write_path = cloud115_source::raw_cache_path(&origin, &path)
        .or_else(|| Some(std::path::PathBuf::from(&path)));
    if let Some(ref wp) = cache_write_path {
        let _ = cache::cover_cache_write(
            &wp.to_string_lossy(),
            page,
            width,
            height,
            crop_tuple,
            &img.rgba,
        );
    }
    Ok(PageImage {
        rgba: img.rgba,
        width: img.width,
        height: img.height,
    })
}

/// FTP 会话信息。
pub struct FtpSessionInfo {
    pub id: u64,
    pub root: String,
    pub capability_label: String,
}

/// 连接 FTP 服务器并建立只读来源会话。
pub async fn ftp_connect(
    host: String,
    port: u16,
    username: String,
    password: String,
    root_path: String,
) -> Result<FtpSessionInfo> {
    let client = tokio::task::spawn_blocking(move || {
        FtpClient::connect(&host, port, &username, &password, &root_path)
    })
    .await??;
    let root = client.root().to_string();
    let id = next_id();
    ftp_sessions().lock().unwrap().insert(id, Arc::new(client));
    Ok(FtpSessionInfo {
        id,
        root,
        capability_label: "ftp".to_string(),
    })
}

/// 断开 FTP 会话。
pub async fn ftp_disconnect(id: u64) {
    let client = ftp_sessions().lock().unwrap().remove(&id);
    if let Some(client) = client {
        let _ = tokio::task::spawn_blocking(move || {
            client.disconnect();
            drop(client);
        })
        .await;
    }
}

/// 列出 FTP 目录。
pub async fn ftp_list(session: u64, path: String) -> Result<Vec<DirEntry>> {
    let client = get_ftp_session(session)?;
    let entries = tokio::task::spawn_blocking(move || client.list(&path)).await??;
    Ok(entries
        .into_iter()
        .map(|entry| DirEntry {
            name: entry.name,
            path: entry.path,
            is_dir: entry.is_dir,
            size: entry.size,
            mtime: entry.mtime,
        })
        .collect())
}

/// 打开 FTP 中的漫画，自动模式下流式优先、失败回退整本下载。
pub async fn open_ftp_book(session: u64, path: String, strategy: String) -> Result<BookInfo> {
    let client = get_ftp_session(session)?;
    let endpoint = client.endpoint().to_string();
    let cache_ns = format!("ftp|{}|{}", endpoint, path);
    let strat = parse_strategy(&strategy);
    let progress = if strat != OpenStrategy::Stream {
        let file_size = {
            let client = Arc::clone(&client);
            let path = path.clone();
            tokio::task::spawn_blocking(move || client.file_size(&path)).await??
        };
        let progress = Arc::new(DownloadProgress::new(file_size));
        ftp_downloads()
            .lock()
            .unwrap()
            .insert(session, Arc::clone(&progress));
        Some(progress)
    } else {
        None
    };
    let book = {
        let client = Arc::clone(&client);
        let path = path.clone();
        tokio::task::spawn_blocking(move || -> Result<Box<dyn document::Document>> {
            let open_local =
                |local_path: std::path::PathBuf| -> Result<Box<dyn document::Document>> {
                    let source = crate::source::local::LocalFile::open(&local_path)?;
                    document::open_document(source, &path)
                };
            match strat {
                OpenStrategy::Download => {
                    let local_path = client.download_to_raw_cache(&path, progress)?;
                    open_local(local_path)
                }
                OpenStrategy::Stream => {
                    if let Some(local_path) = client.raw_cache_path(&path) {
                        open_local(local_path)
                    } else {
                        let len = client.file_size(&path)?;
                        let source = FtpFile::new(Arc::clone(&client), path.clone(), len);
                        document::open_document(source, &path)
                    }
                }
                OpenStrategy::Auto => {
                    if let Some(local_path) = client.raw_cache_path(&path) {
                        open_local(local_path)
                    } else {
                        let streamed = (|| -> Result<Box<dyn document::Document>> {
                            let len = client.file_size(&path)?;
                            let source = FtpFile::new(Arc::clone(&client), path.clone(), len);
                            document::open_document(source, &path)
                        })();
                        match streamed {
                            Ok(book) => Ok(book),
                            Err(error) => {
                                tracing::warn!("FTP 流式打开失败，回退整本下载: {error}");
                                let local_path = client.download_to_raw_cache(&path, progress)?;
                                open_local(local_path)
                            }
                        }
                    }
                }
            }
        })
        .await??
    };
    if strat != OpenStrategy::Stream {
        ftp_downloads().lock().unwrap().remove(&session);
    }
    Ok(register_book(book, &cache_ns))
}

/// 查询 FTP 整本缓存下载进度。
pub fn ftp_download_progress(session: u64) -> f64 {
    ftp_downloads()
        .lock()
        .unwrap()
        .get(&session)
        .map(|progress| progress.fraction())
        .unwrap_or(1.0)
}

/// 检查 FTP 漫画是否已有 raw 缓存。
pub fn ftp_has_raw_cache(session: u64, path: String) -> bool {
    get_ftp_session(session)
        .ok()
        .and_then(|client| client.raw_cache_path(&path))
        .is_some()
}

/// 生成 FTP 漫画封面。
pub async fn ftp_cover(
    session: u64,
    path: String,
    page: u32,
    width: u32,
    height: u32,
    crop: Option<CropRect>,
) -> Result<PageImage> {
    let client = get_ftp_session(session)?;
    let crop_tuple = crop.as_ref().map(|rect| (rect.x, rect.y, rect.w, rect.h));
    let cache_path_string = client.raw_cache_candidate_path(&path).to_string_lossy().to_string();
    if let Some((rgba, cached_width, cached_height)) =
        cache::cover_cache_read(&cache_path_string, page, width, height, crop_tuple)
    {
        return Ok(PageImage {
            rgba,
            width: cached_width,
            height: cached_height,
        });
    }
    let client_for_read = Arc::clone(&client);
    let path_for_read = path.clone();
    let image = tokio::task::spawn_blocking(move || -> Result<crate::decode::DecodedImage> {
        let governor = crate::reader::blocking_request_governor();
        let _permit = governor.acquire(crate::reader::RequestPriority::Cover)?;
        if let Some(local_path) = client_for_read.raw_cache_path(&path_for_read) {
            let source = crate::source::local::LocalFile::open(&local_path)?;
            let book = document::open_document(source, &path_for_read)?;
            let bytes = book.page_bytes(page)?;
            let crop = crop.map(|rect| (rect.x, rect.y, rect.w, rect.h));
            return crate::decode::decode_cover(&bytes, width, height, crop);
        }
        let len = client_for_read.file_size(&path_for_read)?;
        let source = FtpFile::new(Arc::clone(&client_for_read), path_for_read.clone(), len);
        let book = document::open_document(source, &path_for_read)?;
        let bytes = book.page_bytes(page)?;
        let crop = crop.map(|rect| (rect.x, rect.y, rect.w, rect.h));
        crate::decode::decode_cover(&bytes, width, height, crop)
    })
    .await??;
    let _ = cache::cover_cache_write(
        &cache_path_string,
        page,
        width,
        height,
        crop_tuple,
        &image.rgba,
    );
    Ok(PageImage {
        rgba: image.rgba,
        width: image.width,
        height: image.height,
    })
}

/// S3 会话信息。
pub struct S3SessionInfo {
    pub id: u64,
    pub root: String,
    pub capability_label: String,
}

/// 连接 path-style S3 bucket 并建立只读来源会话。
#[allow(clippy::too_many_arguments)]
pub async fn s3_connect(
    endpoint: String,
    bucket: String,
    access_key: String,
    secret_key: String,
    region: String,
    root_path: String,
) -> Result<S3SessionInfo> {
    let client = tokio::task::spawn_blocking(move || {
        S3Client::connect(
            &endpoint,
            &bucket,
            &access_key,
            &secret_key,
            &region,
            &root_path,
        )
    })
    .await??;
    let root = client.root().to_string();
    let id = next_id();
    s3_sessions().lock().unwrap().insert(id, Arc::new(client));
    Ok(S3SessionInfo {
        id,
        root,
        capability_label: "s3".to_string(),
    })
}

/// 断开 S3 会话。
pub async fn s3_disconnect(id: u64) {
    let client = s3_sessions().lock().unwrap().remove(&id);
    if let Some(client) = client {
        let _ = tokio::task::spawn_blocking(move || drop(client)).await;
    }
}

/// 列出 S3 “目录”（ListObjectsV2 + delimiter）。
pub async fn s3_list(session: u64, path: String) -> Result<Vec<DirEntry>> {
    let client = get_s3_session(session)?;
    let entries = tokio::task::spawn_blocking(move || client.list(&path)).await??;
    Ok(entries
        .into_iter()
        .map(|entry| DirEntry {
            name: entry.name,
            path: entry.path,
            is_dir: entry.is_dir,
            size: entry.size,
            mtime: entry.mtime,
        })
        .collect())
}

/// 打开 S3 中的漫画，自动模式下流式优先、失败回退整本下载。
pub async fn open_s3_book(session: u64, path: String, strategy: String) -> Result<BookInfo> {
    let client = get_s3_session(session)?;
    let endpoint = client.endpoint().to_string();
    let cache_ns = format!("s3|{}|{}", endpoint, path);
    let strat = parse_strategy(&strategy);
    let progress = if strat != OpenStrategy::Stream {
        let file_size = {
            let client = Arc::clone(&client);
            let path = path.clone();
            tokio::task::spawn_blocking(move || client.file_size(&path)).await??
        };
        let progress = Arc::new(DownloadProgress::new(file_size));
        s3_downloads()
            .lock()
            .unwrap()
            .insert(session, Arc::clone(&progress));
        Some(progress)
    } else {
        None
    };
    let book = {
        let client = Arc::clone(&client);
        let path = path.clone();
        tokio::task::spawn_blocking(move || -> Result<Box<dyn document::Document>> {
            let open_local =
                |local_path: std::path::PathBuf| -> Result<Box<dyn document::Document>> {
                    let source = crate::source::local::LocalFile::open(&local_path)?;
                    document::open_document(source, &path)
                };
            match strat {
                OpenStrategy::Download => {
                    let local_path = client.download_to_raw_cache(&path, progress)?;
                    open_local(local_path)
                }
                OpenStrategy::Stream => {
                    if let Some(local_path) = client.raw_cache_path(&path) {
                        open_local(local_path)
                    } else {
                        let len = client.file_size(&path)?;
                        let source = S3File::new(Arc::clone(&client), path.clone(), len);
                        document::open_document(source, &path)
                    }
                }
                OpenStrategy::Auto => {
                    if let Some(local_path) = client.raw_cache_path(&path) {
                        open_local(local_path)
                    } else {
                        let streamed = (|| -> Result<Box<dyn document::Document>> {
                            let len = client.file_size(&path)?;
                            let source = S3File::new(Arc::clone(&client), path.clone(), len);
                            document::open_document(source, &path)
                        })();
                        match streamed {
                            Ok(book) => Ok(book),
                            Err(error) => {
                                tracing::warn!("S3 流式打开失败，回退整本下载: {error}");
                                let local_path = client.download_to_raw_cache(&path, progress)?;
                                open_local(local_path)
                            }
                        }
                    }
                }
            }
        })
        .await??
    };
    if strat != OpenStrategy::Stream {
        s3_downloads().lock().unwrap().remove(&session);
    }
    Ok(register_book(book, &cache_ns))
}

/// 查询 S3 整本缓存下载进度。
pub fn s3_download_progress(session: u64) -> f64 {
    s3_downloads()
        .lock()
        .unwrap()
        .get(&session)
        .map(|progress| progress.fraction())
        .unwrap_or(1.0)
}

/// 检查 S3 漫画是否已有 raw 缓存。
pub fn s3_has_raw_cache(session: u64, path: String) -> bool {
    get_s3_session(session)
        .ok()
        .and_then(|client| client.raw_cache_path(&path))
        .is_some()
}

/// 生成 S3 漫画封面。
pub async fn s3_cover(
    session: u64,
    path: String,
    page: u32,
    width: u32,
    height: u32,
    crop: Option<CropRect>,
) -> Result<PageImage> {
    let client = get_s3_session(session)?;
    let crop_tuple = crop.as_ref().map(|rect| (rect.x, rect.y, rect.w, rect.h));
    let cache_path_string = client.raw_cache_candidate_path(&path).to_string_lossy().to_string();
    if let Some((rgba, cached_width, cached_height)) =
        cache::cover_cache_read(&cache_path_string, page, width, height, crop_tuple)
    {
        return Ok(PageImage {
            rgba,
            width: cached_width,
            height: cached_height,
        });
    }
    let client_for_read = Arc::clone(&client);
    let path_for_read = path.clone();
    let result = tokio::task::spawn_blocking(move || -> Result<crate::decode::DecodedImage> {
        let governor = crate::reader::blocking_request_governor();
        let _permit = governor.acquire(crate::reader::RequestPriority::Cover)?;
        if let Some(local_path) = client_for_read.raw_cache_path(&path_for_read) {
            let source = crate::source::local::LocalFile::open(&local_path)?;
            let book = document::open_document(source, &path_for_read)?;
            let bytes = book.page_bytes(page)?;
            let crop = crop.map(|rect| (rect.x, rect.y, rect.w, rect.h));
            return crate::decode::decode_cover(&bytes, width, height, crop);
        }
        let len = client_for_read.file_size(&path_for_read)?;
        let source = S3File::new(Arc::clone(&client_for_read), path_for_read.clone(), len);
        let book = document::open_document(source, &path_for_read)?;
        let bytes = book.page_bytes(page)?;
        let crop = crop.map(|rect| (rect.x, rect.y, rect.w, rect.h));
        crate::decode::decode_cover(&bytes, width, height, crop)
    })
    .await?;
    let image = result?;
    let _ = cache::cover_cache_write(
        &cache_path_string,
        page,
        width,
        height,
        crop_tuple,
        &image.rgba,
    );
    Ok(PageImage {
        rgba: image.rgba,
        width: image.width,
        height: image.height,
    })
}

#[cfg(test)]
mod d2_cache_authority_tests {
    //! P1-D-2：legacy cover 的**双历史 key** 兼容契约（CA 套件）。
    //!
    //! 冻结的 per-family 能力（审阅通过）：
    //! * **Family 1**（webdav / sftp / baidu / 115）：raw 文件删除后，历史 raw path 可由
    //!   production 算法**精确重建** → `present→absent` 必须 HIT。
    //! * **Family 2**（115web / quark）：raw 文件名来自 provider 网络响应 `info.name`
    //!   且**从未持久化** → `present→absent` 属**已证明不可恢复的历史状态**，
    //!   必须 clean MISS，**禁止猜测补齐**。
    //!
    //! 注意：需要 `--test-threads=1`（`cache::set_custom_cache_root` 是进程级全局）。

    use super::*;
    use std::path::{Path, PathBuf};

    const PAGE: u32 = 0;
    const W: u32 = 4;
    const H: u32 = 4;

    struct Fixture {
        kind: &'static str,
        /// Family 2：raw 文件名由 provider 决定，测试用任意"远端文件名"模拟 writer。
        family2: bool,
        expected_authority: &'static str,
        dto: LegacyCoverLocalLookupDto,
    }

    fn base_dto(kind: &str) -> LegacyCoverLocalLookupDto {
        LegacyCoverLocalLookupDto {
            kind: kind.to_string(),
            url: String::new(),
            host: String::new(),
            port: 22,
            app_key: String::new(),
            app_id: String::new(),
            root_id: String::new(),
            root: String::new(),
            logical_path: "/books/demo.cbz".to_string(),
            page: PAGE,
            width: W,
            height: H,
            crop: None,
        }
    }

    /// 六条 authority 路径的 fixture（115 app / web 必须分别覆盖）。
    fn fixtures() -> Vec<Fixture> {
        let mut webdav = base_dto("webdav");
        webdav.url = "https://dav.example.com/dav".to_string();
        let mut sftp22 = base_dto("sftp");
        sftp22.host = "nas.local".to_string();
        sftp22.port = 22;
        let mut sftp_custom = base_dto("sftp");
        sftp_custom.host = "nas.local".to_string();
        sftp_custom.port = 2222;
        let mut baidu = base_dto("baidu");
        baidu.app_key = "appkey".to_string();
        let mut c115 = base_dto("115");
        c115.app_id = "appid".to_string();
        let c115web = base_dto("115web");
        let quark = base_dto("quark");

        vec![
            Fixture {
                kind: "webdav",
                family2: false,
                expected_authority: "https://dav.example.com",
                dto: webdav,
            },
            Fixture {
                kind: "sftp(22)",
                family2: false,
                expected_authority: "nas.local",
                dto: sftp22,
            },
            Fixture {
                kind: "sftp(2222)",
                family2: false,
                expected_authority: "nas.local:2222",
                dto: sftp_custom,
            },
            Fixture {
                kind: "baidu",
                family2: false,
                expected_authority: "baidu:appkey:/",
                dto: baidu,
            },
            Fixture {
                kind: "115",
                family2: false,
                expected_authority: "115:appid:0",
                dto: c115,
            },
            Fixture {
                kind: "115web",
                family2: true,
                expected_authority: "115web:0",
                dto: c115web,
            },
            Fixture {
                kind: "quark",
                family2: true,
                expected_authority: "quark:0",
                dto: quark,
            },
        ]
    }

    fn dto_copy(dto: &LegacyCoverLocalLookupDto) -> LegacyCoverLocalLookupDto {
        LegacyCoverLocalLookupDto {
            kind: dto.kind.clone(),
            url: dto.url.clone(),
            host: dto.host.clone(),
            port: dto.port,
            app_key: dto.app_key.clone(),
            app_id: dto.app_id.clone(),
            root_id: dto.root_id.clone(),
            root: dto.root.clone(),
            logical_path: dto.logical_path.clone(),
            page: dto.page,
            width: dto.width,
            height: dto.height,
            crop: None,
        }
    }

    fn logical(dto: &LegacyCoverLocalLookupDto) -> &str {
        dto.logical_path.as_str()
    }

    /// 确定性 raw 路径：Family 1 用 candidate；Family 2 只有目录（文件名不可推导）。
    fn raw_path_for(fixture: &Fixture, authority: &str) -> Option<PathBuf> {
        let dto = &fixture.dto;
        match dto.kind.as_str() {
            "webdav" => Some(crate::source::webdav::raw_cache_candidate_path(
                authority,
                logical(dto),
            )),
            "sftp" => Some(crate::source::sftp::raw_cache_candidate_path(
                authority,
                logical(dto),
            )),
            "smb" => Some(crate::source::smb::raw_cache_candidate_path(
                authority,
                logical(dto),
            )),
            "baidu" => Some(crate::source::baidu::raw_cache_candidate_path(
                authority,
                logical(dto),
            )),
            "115" => Some(crate::source::cloud115::raw_cache_candidate_path(
                authority,
                logical(dto),
            )),
            _ => None,
        }
    }

    fn raw_dir_for(fixture: &Fixture, authority: &str) -> PathBuf {
        let dto = &fixture.dto;
        match dto.kind.as_str() {
            "115web" => crate::source::cloud115::web_raw_cache_dir(authority, logical(dto)),
            "quark" => crate::source::quark::raw_cache_dir(authority, logical(dto)),
            _ => raw_path_for(fixture, authority)
                .and_then(|p| p.parent().map(Path::to_path_buf))
                .expect("family 1 candidate must have a parent"),
        }
    }

    /// 按"当前 raw 文件是否存在"复刻 production 的 current key 表达式。
    fn current_key(fixture: &Fixture, authority: &str) -> PathBuf {
        let dto = &fixture.dto;
        let logical_buf = PathBuf::from(logical(dto));
        match dto.kind.as_str() {
            "115web" => crate::source::cloud115::web_raw_cache_path(authority, logical(dto))
                .unwrap_or(logical_buf),
            "quark" => {
                crate::source::quark::raw_cache_path(authority, logical(dto)).unwrap_or(logical_buf)
            }
            "webdav" => crate::source::webdav::raw_cache_path(authority, logical(dto))
                .unwrap_or(logical_buf),
            "sftp" => {
                crate::source::sftp::raw_cache_path(authority, logical(dto)).unwrap_or(logical_buf)
            }
            "smb" => {
                crate::source::smb::raw_cache_path(authority, logical(dto)).unwrap_or(logical_buf)
            }
            "baidu" => {
                crate::source::baidu::raw_cache_path(authority, logical(dto)).unwrap_or(logical_buf)
            }
            "115" => crate::source::cloud115::raw_cache_path(authority, logical(dto))
                .unwrap_or(logical_buf),
            other => panic!("unknown kind {other}"),
        }
    }

    /// 模拟 production writer 写出 raw 文件（内容非空），返回其路径。
    fn create_raw(fixture: &Fixture, authority: &str) -> PathBuf {
        let dir = raw_dir_for(fixture, authority);
        std::fs::create_dir_all(&dir).expect("raw dir");
        // Family 2 的文件名来自 provider（任意值）；Family 1 用确定性名。
        let path = if fixture.family2 {
            dir.join("provider-returned-name.cbz")
        } else {
            raw_path_for(fixture, authority).expect("family 1 raw path")
        };
        std::fs::write(&path, b"raw-bytes").expect("raw write");
        path
    }

    fn remove_raw(path: &Path) {
        let _ = std::fs::remove_file(path);
    }

    fn fresh_root(name: &str) {
        let root = std::env::temp_dir().join(format!("rch_p1d2_ca_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        crate::cache::set_custom_cache_root(root.to_str().unwrap());
    }

    fn write_cover(key: &Path) {
        let rgba = vec![7u8; (W * H * 4) as usize];
        crate::cache::cover_cache_write(&key.to_string_lossy(), PAGE, W, H, None, &rgba).unwrap();
    }

    /// 保证测试结束时恢复默认 cache root（即使 panic），
    /// 否则会污染同进程内其它测试（曾导致 cache::tests::cache_root_defaults_to_appdata 失败）。
    struct CacheRootGuard;
    impl Drop for CacheRootGuard {
        fn drop(&mut self) {
            crate::cache::set_custom_cache_root("");
        }
    }

    /// CA-4：冻结六条 authority 的现有字面规则（**不定义任何新 normalization**）。
    #[test]
    fn d2_ca4_authority_literals_are_frozen() {
        let _guard = CacheRootGuard;
        fresh_root("ca4");
        for fixture in fixtures() {
            let authority = legacy_cover_authority(&fixture.dto)
                .unwrap_or_else(|| panic!("authority must derive for {}", fixture.kind));
            assert_eq!(
                authority, fixture.expected_authority,
                "authority literal changed for {}",
                fixture.kind
            );
        }
    }

    /// CA-2 / CA-1：**完全没有 runtime session** 时，六条路径当前可恢复的旧缓存都能被读到。
    ///
    /// 这里没有任何 session/registry/epoch 参与 —— reader 只用 logical fields。
    #[test]
    fn d2_ca1_ca2_sessionless_lookup_reads_existing_caches() {
        let _guard = CacheRootGuard;
        fresh_root("ca12");
        for fixture in fixtures() {
            let authority = legacy_cover_authority(&fixture.dto).unwrap();
            // 当前状态：raw 存在（production writer 会以 raw path 为键写 cover）
            let raw = create_raw(&fixture, &authority);
            let key = current_key(&fixture, &authority);
            assert_eq!(key, raw, "current key must be the probed raw path");
            write_cover(&key);

            let hit = read_legacy_cover_local(dto_copy(&fixture.dto)).expect("sessionless hit");
            assert_eq!(hit.width, W);
            assert_eq!(hit.height, H);
            assert_eq!(hit.rgba.len(), (W * H * 4) as usize);
        }
    }

    /// CA-STATE-1 / 2 / 3 / 4：raw 状态转换矩阵。
    ///
    /// Family 1 四种全 HIT；Family 2 的 `present→absent` 为已证明不可恢复 → MISS。
    #[test]
    fn d2_ca_state_transition_matrix() {
        let _guard = CacheRootGuard;
        let mut failures: Vec<String> = Vec::new();
        for (index, fixture) in fixtures().into_iter().enumerate() {
            fresh_root(&format!("state{index}"));
            let authority = legacy_cover_authority(&fixture.dto).unwrap();
            for (transition, (write_present, read_present)) in
                [(true, true), (false, false), (true, false), (false, true)]
                    .into_iter()
                    .enumerate()
            {
                // 每个状态转换都必须从**干净的 cover 缓存**开始，否则上一轮写在
                // 另一个 key 下的 .cover 会造成假命中（测试自身的状态泄漏）。
                fresh_root(&format!("state{index}_{transition}"));
                // 每次转换都从干净的 raw 状态开始。
                let raw = create_raw(&fixture, &authority);
                if !write_present {
                    remove_raw(&raw);
                }
                let write_key = current_key(&fixture, &authority);
                write_cover(&write_key);

                // 调整到"读取时"的 raw 状态。
                match read_present {
                    true => {
                        let _ = create_raw(&fixture, &authority);
                    }
                    false => remove_raw(&raw),
                }

                let hit = read_legacy_cover_local(dto_copy(&fixture.dto)).is_some();
                let unrecoverable = fixture.family2 && write_present && !read_present;
                let expected = !unrecoverable;
                if hit != expected {
                    failures.push(format!(
                        "{} write_raw_present={write_present} read_raw_present={read_present} => got hit={hit} want hit={expected}",
                        fixture.kind
                    ));
                }
                // 清理，保证下一次转换从确定状态开始。
                remove_raw(&raw);
            }
        }
        assert!(
            failures.is_empty(),
            "CA state matrix violated in {} case(s):\n  {}",
            failures.len(),
            failures.join("\n  ")
        );
    }

    /// CA-STATE-3-UNRECOVERABLE（冻结已证明的局限，**不是失败**）：
    ///
    /// 115-web / Quark：raw 存在时以 raw-key 写入 cover → 删除 raw → 保留 `.cover`
    /// → sessionless lookup 必须 **clean MISS**。
    ///
    /// 原因：`remote filename was not durably persisted; historical raw key cannot be
    /// reconstructed`（文件名来自 provider 网络响应的 `info.name`）。
    /// 禁止任何猜测补齐（不扫 `.cover` 目录、不枚举 hash、不调 provider、不建 session）。
    #[test]
    fn d2_ca_state3_unrecoverable_for_family2_is_a_clean_miss() {
        let _guard = CacheRootGuard;
        fresh_root("state3");
        for fixture in fixtures().into_iter().filter(|f| f.family2) {
            let authority = legacy_cover_authority(&fixture.dto).unwrap();
            let raw = create_raw(&fixture, &authority);
            let write_key = current_key(&fixture, &authority);
            write_cover(&write_key);
            // 该 `.cover` 确实存在（证明是"不可达"而不是"没写过"）。
            assert!(
                crate::cache::cover_cache_read(&write_key.to_string_lossy(), PAGE, W, H, None)
                    .is_some(),
                "the historical raw-key cover must really exist on disk"
            );
            remove_raw(&raw);

            assert!(
                read_legacy_cover_local(dto_copy(&fixture.dto)).is_none(),
                "{} must be a clean MISS when the historical raw filename is gone",
                fixture.kind
            );
        }
    }

    /// CA-3：miss 时完全无副作用（无 session / 无 provider / 不产生额外文件）。
    #[test]
    fn d2_ca3_miss_is_side_effect_free() {
        let _guard = CacheRootGuard;
        fresh_root("ca3");
        for (index, fixture) in fixtures().into_iter().enumerate() {
            let before: Option<usize> = None;
            let _ = before;
            let cover_dir = crate::cache::CacheDir::Cover.path();
            let count_files = |dir: &Path| -> usize {
                std::fs::read_dir(dir)
                    .map(|it| it.flatten().count())
                    .unwrap_or(0)
            };
            let before_cover = count_files(&cover_dir);
            // 无任何 raw、无任何 cover。
            assert!(
                read_legacy_cover_local(dto_copy(&fixture.dto)).is_none(),
                "fixture {index} must miss"
            );
            assert_eq!(
                count_files(&cover_dir),
                before_cover,
                "a miss must not create cache files (fixture {index})"
            );
        }
    }

    /// R5：local-only lookup **永不** fallback 到 provider —— 它不接受 session、
    /// 也不返回任何"需要联网"的信号；miss 就是 `None`。
    #[test]
    fn d2_r5_local_lookup_never_falls_back_to_provider() {
        let _guard = CacheRootGuard;
        fresh_root("r5");
        // 即便传进来的 kind 完全未知，也只是 None，不会尝试任何网络路径。
        let mut unknown = base_dto("unknown-provider");
        unknown.url = "https://dav.example.com/dav".to_string();
        assert!(read_legacy_cover_local(unknown).is_none());
    }
}
