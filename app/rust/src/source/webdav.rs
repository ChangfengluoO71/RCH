//! WebDAV 书源:PROPFIND 列目录 + HTTP Range 流式读取。
//!
//! 用 reqwest(blocking)手写,精确控制 Range 行为,不引入现成 WebDAV 客户端库。
//! 远程 ZIP/CBZ 复用与本地相同的流式路径:打开只读文件尾部中心目录,
//! 读某页只发该页所需的 Range 请求——远程大文件也能即点即读。

use super::{ByteSource, Entry};
use crate::remote_scan::adapter::{classify_range_probe_response, RangeProbe, RemoteScanError};
use anyhow::{anyhow, bail, Context, Result};
use percent_encoding::{percent_decode_str, utf8_percent_encode, AsciiSet, CONTROLS};
use reqwest::blocking::Client;
use reqwest::header::RANGE;
use reqwest::{Method, StatusCode, Url};
use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// 路径段需要 percent-encode 的字符。
const PATH_SEGMENT: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'`')
    .add(b'{')
    .add(b'}');

/// 对路径逐段 percent-encode,保留 `/` 分隔。
fn encode_path(path: &str) -> String {
    path.split('/')
        .map(|seg| utf8_percent_encode(seg, PATH_SEGMENT).to_string())
        .collect::<Vec<_>>()
        .join("/")
}

/// percent-decode(处理服务器返回的编码 href)。
fn decode_str(s: &str) -> String {
    percent_decode_str(s)
        .decode_utf8()
        .map(|c| c.into_owned())
        .unwrap_or_else(|_| s.to_string())
}

/// 将 URL 路径归一化为请求基础前缀：去尾部斜杠；空或 `/` 表示根目录。
fn normalize_base(path: &str) -> String {
    let mut b = path.trim_end_matches('/');
    if b == "/" {
        b = "";
    }
    b.to_string()
}

/// 把 href(可能是完整 URL 或服务器绝对路径)统一为服务器绝对路径。
fn href_to_path(href: &str) -> String {
    // 先按完整 URL 解析取路径部分,否则按路径处理;最后统一 percent-decode。
    let path_part = if let Ok(u) = Url::parse(href) {
        u.path().to_string()
    } else {
        href.to_string()
    };
    decode_str(&path_part)
}

/// WebDAV 客户端(blocking,配合 spawn_blocking 使用)。
pub struct WebDavClient {
    client: Client,
    /// scheme://host[:port],不含路径(路径由每次调用的绝对路径给出)。
    origin: String,
    /// URL 携带的基础路径前缀(如 `/dav`),用于把相对路径补全;空串表示根目录。
    base: String,
    user: String,
    pass: String,
    /// 服务器能力报告(连接时自动探测)。
    pub capability: ServerCapability,
}

/// 服务器能力探测结果。
#[derive(Debug, Clone)]
pub struct ServerCapability {
    pub range_supported: bool,
    /// 平均 RTT(毫秒),基于几次 HEAD 请求。
    pub avg_rtt_ms: f64,
    /// 建议的最大并发请求数。
    pub max_concurrency: u32,
}

impl Default for ServerCapability {
    fn default() -> Self {
        Self {
            range_supported: true,
            avg_rtt_ms: 0.0,
            max_concurrency: 2,
        }
    }
}

/// WebDAV 下载进度追踪(用于 Flutter 端展示进度条)。
pub struct DownloadProgress {
    pub total: AtomicU64,
    pub downloaded: AtomicU64,
}

impl DownloadProgress {
    pub fn new(total: u64) -> Self {
        DownloadProgress {
            total: AtomicU64::new(total),
            downloaded: AtomicU64::new(0),
        }
    }

    pub fn fraction(&self) -> f64 {
        let t = self.total.load(Ordering::SeqCst);
        if t == 0 {
            return 1.0;
        }
        (self.downloaded.load(Ordering::SeqCst) as f64) / (t as f64)
    }
}

/// 根据 origin + path 计算出 raw/ 缓存路径并检查是否存在。
/// 若已存在（非空文件），返回其本地路径；否则返回 None。
/// raw/ 缓存的**确定性候选路径**（P1-D-2，Family 1）。
///
/// 这是从 `raw_cache_path` **原样抽取**的纯计算部分：hash / 目录 / 文件名逐字保持，
/// 但**不做任何 filesystem probe**。用途：当 raw 文件已被删除时，仍能重建
/// "历史上它原本位于哪里"，从而重建 raw-key 的 cover 缓存键。
pub fn raw_cache_candidate_path(origin: &str, path: &str) -> PathBuf {
    use std::hash::{Hash, Hasher};
    let name = path.rsplit('/').next().unwrap_or("file.cbz");
    let hash = {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        format!("{}{}", origin, path).hash(&mut h);
        format!("{:016x}", h.finish())
    };
    crate::cache::CacheDir::Raw.path().join(&hash).join(name)
}

pub fn raw_cache_path(origin: &str, path: &str) -> Option<PathBuf> {
    // 保持既有副作用（创建 raw/ 目录）与失败即 None 的语义不变。
    crate::cache::CacheDir::Raw.ensure().ok()?;
    let file_path = raw_cache_candidate_path(origin, path);
    match std::fs::metadata(&file_path) {
        Ok(meta) if meta.len() > 0 => Some(file_path),
        _ => None,
    }
}

impl WebDavClient {
    fn jianguoyun(&self) -> bool {
        self.origin == "https://dav.jianguoyun.com"
    }
    fn accepts_tag(&self, tag: &str) -> bool {
        let standard = tag.len() >= 2
            && tag.starts_with('"')
            && tag.ends_with('"')
            && tag[1..tag.len() - 1]
                .bytes()
                .all(|b| b == 33 || (35..=126).contains(&b));
        // 坚果云 GET 返回不带引号的令牌，补引号后服务端拒绝匹配。
        standard
            || (self.jianguoyun()
                && tag.len() == 22
                && tag
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-+/".contains(&b)))
    }
    fn sync_http() -> Result<Client> {
        Ok(Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(60))
            .build()?)
    }
    // 首次创建不能直接 PUT。冲突只清理本次随机候选，绝不删除目标。
    fn create_by_move(&self, http: &Client, path: &str, body: &[u8]) -> Result<bool> {
        let candidate = self.url(&format!("{path}.rch-{:032x}.tmp", rand::random::<u128>()));
        let upload = http
            .put(&candidate)
            .basic_auth(&self.user, Some(&self.pass))
            .body(body.to_vec())
            .send()?;
        if upload.status() != StatusCode::CREATED {
            bail!("候选文件创建异常 HTTP {}", upload.status())
        }
        let moved = http
            .request(Method::from_bytes(b"MOVE")?, &candidate)
            .basic_auth(&self.user, Some(&self.pass))
            .header("Destination", self.url(path))
            .header("Overwrite", "F")
            .send();
        if matches!(&moved,Ok(r) if r.status()==StatusCode::CREATED) {
            return Ok(true);
        }
        let cleanup = http
            .delete(&candidate)
            .basic_auth(&self.user, Some(&self.pass))
            .send()?;
        if !matches!(cleanup.status().as_u16(), 200 | 204 | 404) {
            bail!("候选文件清理失败 HTTP {}", cleanup.status())
        }
        match moved?.status().as_u16() {
            409 | 412 => Ok(false),
            s => bail!("条件移动失败 HTTP {s}"),
        }
    }
    pub(crate) fn versioned_get(&self, path: &str) -> Result<Option<(Vec<u8>, String)>> {
        let url = self.url(path);
        let resp = Self::sync_http()?
            .get(&url)
            .basic_auth(&self.user, Some(&self.pass))
            .header("Cache-Control", "no-cache")
            .send()?;
        if resp.url() != &Url::parse(&url)? {
            bail!("同步资源发生重定向，已停写");
        }
        if resp.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if resp.status() != StatusCode::OK {
            bail!("同步读取失败 HTTP {}", resp.status())
        }
        if resp.headers().get_all("ETag").iter().count() != 1 {
            bail!("服务未返回唯一 ETag，已停写");
        }
        let tag = resp
            .headers()
            .get("ETag")
            .context("服务未提供强 ETag，已停写")?
            .to_str()?
            .to_owned();
        if !self.accepts_tag(&tag) {
            bail!("无效或弱 ETag，已停写")
        }
        Ok(Some((resp.bytes()?.to_vec(), tag)))
    }
    pub(crate) fn conditional_put(
        &self,
        path: &str,
        body: &[u8],
        etag: Option<&str>,
    ) -> Result<bool> {
        let http = Self::sync_http()?;
        if etag.is_none() && self.jianguoyun() {
            return self.create_by_move(&http, path, body);
        }
        let req = http
            .put(self.url(path))
            .basic_auth(&self.user, Some(&self.pass));
        let req = match etag {
            Some(tag) if !self.accepts_tag(tag) => bail!("版本令牌非法，已停写"),
            Some(tag) => req.header("If-Match", tag),
            None => req.header("If-None-Match", "*"),
        };
        match req.body(body.to_vec()).send()?.status().as_u16() {
            200 | 201 | 204 => Ok(true),
            412 => Ok(false),
            s => bail!("条件上传失败 HTTP {s}"),
        }
    }
}

impl WebDavClient {
    /// 创建客户端;返回 (client, 初始浏览路径)。
    pub fn new(base: &str, user: &str, pass: &str) -> Result<(Self, String)> {
        let client = Client::builder()
            .timeout(Duration::from_secs(60))
            .connect_timeout(Duration::from_secs(10))
            .build()
            .context("创建 HTTP 客户端失败")?;
        let u = Url::parse(base).context("无效的 WebDAV URL")?;
        let host = u.host_str().ok_or_else(|| anyhow!("URL 缺少主机"))?;
        let mut origin = format!("{}://{}", u.scheme(), host);
        if let Some(port) = u.port() {
            origin = format!("{}:{}", origin, port);
        }
        let root = if u.path().is_empty() {
            "/".to_string()
        } else {
            u.path().to_string()
        };
        let base = normalize_base(&root);
        Ok((
            WebDavClient {
                client,
                origin,
                base,
                user: user.to_string(),
                pass: pass.to_string(),
                capability: ServerCapability::default(),
            },
            root,
        ))
    }

    fn url(&self, path: &str) -> String {
        let p = if path.starts_with('/') {
            path.to_string()
        } else {
            format!("/{}", path)
        };
        // 基础前缀补全：URL 携带 `/dav` 时,相对路径(如同步目录)自动补上;
        // PROPFIND 返回的 href 已含前缀,不会重复拼接。
        let full = if self.base.is_empty()
            || p == self.base
            || p.starts_with(&format!("{}/", self.base))
        {
            p
        } else {
            format!("{}{}", self.base, p)
        };
        format!("{}{}", self.origin, encode_path(&full))
    }

    /// 服务器 origin(scheme://host[:port]),用于缓存命名空间等。
    pub fn origin(&self) -> &str {
        &self.origin
    }

    fn propfind(&self, path: &str, depth: &str) -> Result<String> {
        let resp = self
            .client
            .request(Method::from_bytes(b"PROPFIND").unwrap(), self.url(path))
            .header("Depth", depth)
            .basic_auth(&self.user, Some(&self.pass))
            .send()
            .context("PROPFIND 请求失败")?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().unwrap_or_default();
            let hint = match status.as_u16() {
                401 => "用户名或密码错误",
                403 => "没有访问权限",
                404 => "路径不存在",
                405 => "地址可能缺少 WebDAV 路径前缀(如 /dav),或服务不支持 PROPFIND",
                429 => "请求过于频繁，请稍后再试",
                _ => "",
            };
            if body.len() > 300 {
                bail!(
                    "PROPFIND 失败:HTTP {} {}{}",
                    status.as_u16(),
                    hint,
                    &body[..300]
                );
            } else if !body.is_empty() {
                bail!(
                    "PROPFIND 失败:HTTP {} {}. 请检查地址是否包含完整的 WebDAV 路径(如 /dav)。{}",
                    status.as_u16(),
                    hint,
                    body
                );
            } else {
                bail!(
                    "PROPFIND 失败:HTTP {} {}. ({})",
                    status.as_u16(),
                    hint,
                    self.url(path)
                );
            }
        }
        resp.text().context("读取 PROPFIND 响应失败")
    }

    /// 测试连接 + 自动探测服务器能力。
    /// 集合层 Range 探测的"可以容忍"状态码（生产实现）。
    ///
    /// 为什么需要：探测对象是 root（集合）。返回 405/501 表示**该方法在集合上不被允许**，
    /// 与"文件是否支持 Range"无关 ⇒ 不能因此判定登录失败（否则整个源没有会话）。
    pub fn check_and_probe(&mut self, root: &str) -> Result<()> {
        // 1. 基础连通性测试（顺便取样一次**真实成功往返**，供下面的 RTT 复用）
        let probe_started = std::time::Instant::now();
        self.propfind(root, "0")?;
        let propfind_ms = probe_started.elapsed().as_secs_f64() * 1000.0;

        // 2. Range 支持探测。
        //
        // 2026-09-22（真机定位）：探测跑在**集合**（root，如 `/dav`）上，而 Alist/OpenList 这类服务
        // 对**集合**的带 Range GET 返回 **405 Method Not Allowed** ✗ —— 这不代表文件不支持 Range，
        // 却让整次登录失败 ⇒ 该源没有会话 ⇒ 封面队列永远停在 pending（用户视角："点刷新没反应"）。
        // 处置：405/501 视为"集合层不支持探测"，**乐观假设支持 Range 并继续**；
        // 读路径对真正不支持 Range 的服务器本来就有整包回退（`download_full_file_to_raw`），
        // 所以乐观默认不会造成功能缺失，只影响性能取舍。
        match self.range_probe_checked(root) {
            Ok(probe) => self.capability.range_supported = probe.supported,
            Err(RemoteScanError::HttpStatus { ref stage, status })
                if stage == "range_probe" && range_probe_status_is_tolerable(status) =>
            {
                crate::remote_scan::diag::note(&format!(
                    "webdav_range_probe_tolerated status={status} root_is_collection=true assumption=supported"
                ));
                self.capability.range_supported = true;
            }
            Err(error) => return Err(anyhow!(error.to_string())),
        }

        // 3. RTT：优先复用刚才那次成功往返（2026-09-22 优化）。
        // 旧实现固定发 **3 次 HEAD** 取平均，并在失败时按 +500ms 计 ✗：
        // 实测 Alist/OpenList 对 HEAD 返回 405（仍算一次完整往返 ✗），
        // 于是每次建会话白白多花 2 次往返，且把 avg_rtt_ms 抬高、并发档位被压到最低 ✗。
        self.capability.avg_rtt_ms = self.probe_rtt(root, propfind_ms);

        // 4. 并发建议:根据 RTT 分级
        self.capability.max_concurrency = if self.capability.avg_rtt_ms < 20.0 {
            4 // 本地/NAS
        } else if self.capability.avg_rtt_ms < 100.0 {
            3 // 远程但较快
        } else {
            2 // 慢速远程
        };

        Ok(())
    }

    /// 往返时间取样：**只试一次** HEAD；不支持（或出错）就直接复用调用方提供的
    /// 成功往返时间（`fallback_ms`）。
    ///
    /// 2026-09-22：旧实现固定 3 次 HEAD + 失败按 500ms 计，在 Alist/OpenList 上
    /// 每次建会话都多花 2 次往返，并把并发档位压到最低 ✗。
    fn probe_rtt(&self, root: &str, fallback_ms: f64) -> f64 {
        let started = std::time::Instant::now();
        match self
            .client
            .head(self.url(root))
            .basic_auth(&self.user, Some(&self.pass))
            .send()
        {
            Ok(resp) => {
                let _ = resp.text();
                let ms = started.elapsed().as_secs_f64() * 1000.0;
                if ms > 0.0 {
                    ms
                } else {
                    fallback_ms
                }
            }
            Err(_) => fallback_ms,
        }
    }

    /// 测试连接(仅连通性,不做能力探测)。
    pub fn check(&self, root: &str) -> Result<()> {
        self.propfind(root, "0").map(|_| ())
    }

    /// 列目录(Depth:1),去掉父目录自身,目录在前自然排序。
    pub fn list(&self, path: &str) -> Result<Vec<Entry>> {
        let xml = self.propfind(path, "1")?;
        let mut entries = parse_multistatus(&xml)?;
        let norm = |p: &str| p.trim_end_matches('/').to_string();
        let target = norm(path);
        entries.retain(|e| norm(&e.path) != target && !e.name.is_empty());
        entries.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| crate::util::natural_cmp(&a.name, &b.name))
        });
        Ok(entries)
    }

    /// 获取文件大小(getcontentlength,Depth:0)。
    pub fn file_size(&self, path: &str) -> Result<u64> {
        let xml = self.propfind(path, "0")?;
        let entries = parse_multistatus(&xml)?;
        entries
            .first()
            .map(|e| e.size)
            .filter(|s| *s > 0)
            .ok_or_else(|| anyhow!("无法获取文件大小:{}", path))
    }

    /// 上传文件（PUT，P2 同步包推送；需服务器支持 WebDAV 写）。
    pub fn upload_file(&self, path: &str, data: &[u8]) -> Result<()> {
        let resp = self
            .client
            .put(self.url(path))
            .basic_auth(&self.user, Some(&self.pass))
            .body(data.to_vec())
            .send()
            .context("PUT 上传请求失败")?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().unwrap_or_default();
            let hint = match status.as_u16() {
                401 => "用户名或密码错误",
                403 => "没有写入权限",
                404 => "目标路径不存在（需先创建 RCH/sync 目录）",
                409 => "服务器不支持在此路径创建",
                507 => "服务器存储空间不足",
                _ => "",
            };
            let snippet = if body.len() > 300 {
                &body[..300]
            } else {
                &body
            };
            bail!("上传失败:HTTP {} {}{}", status.as_u16(), hint, snippet);
        }
        Ok(())
    }

    /// 下载完整文件到内存（GET，P2 同步包拉取；不依赖 Range）。
    pub fn download_file(&self, path: &str) -> Result<Vec<u8>> {
        let resp = self
            .client
            .get(self.url(path))
            .basic_auth(&self.user, Some(&self.pass))
            .send()
            .context("GET 下载请求失败")?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().unwrap_or_default();
            let hint = match status.as_u16() {
                401 => "用户名或密码错误",
                403 => "没有访问权限",
                404 => "文件不存在（可能尚未推送）",
                _ => "",
            };
            let snippet = if body.len() > 300 {
                &body[..300]
            } else {
                &body
            };
            bail!("下载失败:HTTP {} {}{}", status.as_u16(), hint, snippet);
        }
        Ok(resp.bytes().context("读取下载响应失败")?.to_vec())
    }

    /// 幂等创建目录（MKCOL：201=新建，405=已存在）。
    pub fn make_dir(&self, path: &str) -> Result<()> {
        let resp = self
            .client
            .request(Method::from_bytes(b"MKCOL").unwrap(), self.url(path))
            .basic_auth(&self.user, Some(&self.pass))
            .send()
            .context("MKCOL 创建目录请求失败")?;
        let status = resp.status();
        if !matches!(status.as_u16(), 201 | 405) {
            let body = resp.text().unwrap_or_default();
            let snippet = if body.len() > 300 {
                &body[..300]
            } else {
                &body
            };
            bail!("创建目录失败:HTTP {} {}", status.as_u16(), snippet);
        }
        Ok(())
    }

    /// 删除文件（DELETE；404 视为成功，用于归档清理）。
    pub fn delete_file(&self, path: &str) -> Result<()> {
        let resp = self
            .client
            .delete(self.url(path))
            .basic_auth(&self.user, Some(&self.pass))
            .send()
            .context("DELETE 请求失败")?;
        let status = resp.status();
        if !status.is_success() && status != StatusCode::NOT_FOUND {
            let body = resp.text().unwrap_or_default();
            let hint = match status.as_u16() {
                401 => "用户名或密码错误",
                403 => "没有删除权限",
                _ => "",
            };
            let snippet = if body.len() > 300 {
                &body[..300]
            } else {
                &body
            };
            bail!("删除失败:HTTP {} {}{}", status.as_u16(), hint, snippet);
        }
        Ok(())
    }

    /// 移动/重命名文件（MOVE；同步状态 manifest 原子提交用：先写 .tmp 再 MOVE）。
    pub fn move_file(&self, from: &str, to: &str) -> Result<()> {
        let resp = self
            .client
            .request(Method::from_bytes(b"MOVE").unwrap(), self.url(from))
            .header("Destination", self.url(to))
            // RFC 4918：不带 Overwrite: T 时目标已存在返回 409 DuplicateName。
            .header("Overwrite", "T")
            .basic_auth(&self.user, Some(&self.pass))
            .send()
            .context("MOVE 请求失败")?;
        let status = resp.status();
        if !status.is_success() {
            if status == StatusCode::CONFLICT {
                // 坚果云等服务器忽略 Overwrite: T，目标已存在仍返回 409 →
                // 先删除目标再重试一次（保持"先写 tmp 再 MOVE"的原子语义）。
                self.delete_file(to)?;
                let retry = self
                    .client
                    .request(Method::from_bytes(b"MOVE").unwrap(), self.url(from))
                    .header("Destination", self.url(to))
                    .basic_auth(&self.user, Some(&self.pass))
                    .send()
                    .context("MOVE 重试请求失败")?;
                if !retry.status().is_success() {
                    let status = retry.status();
                    let body = retry.text().unwrap_or_default();
                    let snippet = if body.len() > 300 {
                        &body[..300]
                    } else {
                        &body
                    };
                    bail!(
                        "移动失败:HTTP {} {}{}",
                        status.as_u16(),
                        if body.is_empty() { "" } else { " " },
                        snippet
                    );
                }
                return Ok(());
            }
            let body = resp.text().unwrap_or_default();
            let snippet = if body.len() > 300 {
                &body[..300]
            } else {
                &body
            };
            bail!(
                "移动失败:HTTP {} {}{}",
                status.as_u16(),
                if body.is_empty() { "" } else { " " },
                snippet
            );
        }
        Ok(())
    }

    /// 探测服务器是否支持 Range(对 bytes=0-0 应返回 206)。
    pub fn range_supported(&self, path: &str) -> Result<bool> {
        self.range_probe_checked(path)
            .map(|probe| probe.supported)
            .map_err(|error| anyhow!(error.to_string()))
    }

    /// 带统一错误语义的 Range 探测；不读取/记录响应正文。
    pub fn range_probe_checked(
        &self,
        path: &str,
    ) -> std::result::Result<RangeProbe, RemoteScanError> {
        let resp = self
            .client
            .get(self.url(path))
            .header(RANGE, "bytes=0-0")
            .basic_auth(&self.user, Some(&self.pass))
            .send()
            .map_err(|_| RemoteScanError::TransientNetwork("range_probe_network".into()))?;
        let status = resp.status().as_u16();
        let content_range = resp
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|value| value.to_str().ok());
        let content_length = resp
            .headers()
            .get(reqwest::header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok());
        classify_range_probe_response(status, content_range, content_length)
    }

    /// 下载完整文件到 raw/ 本地磁盘缓存(用于不支持 Range 的服务器回退)。
    /// 若本地已有缓存(非空),直接复用;否则 GET 整包落盘后返回本地 ByteSource 包装。
    pub fn download_full(
        &self,
        path: &str,
    ) -> Result<
        WebDavFile, // 返回 WebDavFile 包装,而非 LocalFile(避免中间再装箱)
    > {
        use std::hash::{Hash, Hasher};

        let cache_dir = crate::cache::CacheDir::Raw
            .ensure()
            .context("创建 raw/ 缓存目录失败")?;
        let name = path.rsplit('/').next().unwrap_or("file.cbz");
        let hash = {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            format!("{}{}", self.origin, path).hash(&mut h);
            format!("{:016x}", h.finish())
        };
        let dir = cache_dir.join(&hash);
        std::fs::create_dir_all(&dir).ok();
        let file_path = dir.join(name);

        // 已有缓存则直接用
        if let Ok(meta) = std::fs::metadata(&file_path) {
            if meta.len() > 0 {
                let f = std::fs::File::open(&file_path).context("打开缓存文件失败")?;
                return Ok(WebDavFile::from_local(
                    Arc::new(WebDavClient {
                        client: self.client.clone(),
                        origin: self.origin.clone(),
                        base: self.base.clone(),
                        user: self.user.clone(),
                        pass: self.pass.clone(),
                        capability: self.capability.clone(),
                    }),
                    path.to_string(),
                    meta.len(),
                    f,
                ));
            }
        }

        // 下载整包落盘
        let mut resp = self
            .client
            .get(self.url(path))
            .basic_auth(&self.user, Some(&self.pass))
            .send()
            .map_err(|e| anyhow!("下载整文件失败:{}", e))?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().unwrap_or_default();
            anyhow::bail!(
                "下载失败:HTTP {} {} {}",
                status.as_u16(),
                match status.as_u16() {
                    401 => "用户名或密码错误",
                    403 => "没有访问权限",
                    429 => "请求过于频繁",
                    _ => "",
                },
                body.chars().take(200).collect::<String>(),
            );
        }

        let mut writer = crate::cache::AtomicCacheFile::create(&file_path)?;
        // RG-A：改为分块写入临时文件，成功后再原子发布（不再直接写最终路径）。
        {
            let mut chunk = [0u8; 64 * 1024];
            loop {
                let n = resp.read(&mut chunk).context("读取下载流失败")?;
                if n == 0 {
                    break;
                }
                writer.write_all(&chunk[..n])?;
            }
        }
        writer.commit()?;
        let f = std::fs::File::open(&file_path).context("打开缓存文件失败")?;
        Ok(WebDavFile::from_local(
            Arc::new(WebDavClient {
                client: self.client.clone(),
                origin: self.origin.clone(),
                base: self.base.clone(),
                user: self.user.clone(),
                pass: self.pass.clone(),
                capability: self.capability.clone(),
            }),
            path.to_string(),
            std::fs::metadata(&file_path).map(|m| m.len()).unwrap_or(0),
            f,
        ))
    }

    /// 将远程文件下载到 raw/ 缓存目录。
    /// 若本地已有缓存（非空），直接复用；否则 GET 整包落盘。
    /// 返回本地文件路径，供 LocalFile 打开。
    /// 这是四层架构的入口：WebDAV -> raw/ -> 本地阅读。
    /// `progress` 可选: 提供进度追踪,下载过程中更新 `downloaded` 字段。
    pub fn download_to_raw_cache(
        &self,
        path: &str,
        progress: Option<Arc<DownloadProgress>>,
    ) -> Result<PathBuf> {
        use std::hash::{Hash, Hasher};

        let raw_dir = crate::cache::CacheDir::Raw
            .ensure()
            .context("创建 raw/ 缓存目录失败")?;

        let name = path.rsplit('/').next().unwrap_or("file.cbz");
        let hash = {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            format!("{}{}", self.origin, path).hash(&mut h);
            format!("{:016x}", h.finish())
        };
        let dir = raw_dir.join(&hash);
        std::fs::create_dir_all(&dir).ok();
        let file_path = dir.join(name);

        // 已有缓存(非空)则直接复用
        if let Ok(meta) = std::fs::metadata(&file_path) {
            if meta.len() > 0 {
                if let Some(p) = &progress {
                    p.downloaded
                        .store(p.total.load(Ordering::SeqCst), Ordering::SeqCst);
                }
                return Ok(file_path);
            }
        }

        // 下载整包
        let mut resp = self
            .client
            .get(self.url(path))
            .basic_auth(&self.user, Some(&self.pass))
            .send()
            .map_err(|e| anyhow!("下载整文件失败: {e}"))?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().unwrap_or_default();
            anyhow::bail!(
                "下载失败: HTTP {} {} {}",
                status.as_u16(),
                match status.as_u16() {
                    401 => "用户名或密码错误",
                    403 => "没有访问权限",
                    429 => "请求过于频繁",
                    _ => "",
                },
                body.chars().take(200).collect::<String>(),
            );
        }

        let total = resp.content_length().unwrap_or(0);
        if let Some(p) = &progress {
            p.total.store(total, Ordering::SeqCst); // 更新文件实际大小
        }

        let mut writer = crate::cache::AtomicCacheFile::create(&file_path)?;
        let mut buf = [0u8; 64 * 1024]; // 64KB 读缓冲
        let mut written: u64 = 0;
        loop {
            let n = resp.read(&mut buf).context("读取响应流失败")?;
            if n == 0 {
                break;
            }
            writer.write_all(&buf[..n])?;
            written += n as u64;
            if let Some(p) = &progress {
                p.downloaded.store(written, Ordering::SeqCst);
            }
        }
        writer.commit()
    }

    /// Range 读取:从 offset 读满 buf 或到文件尾,返回实际字节数。
    pub fn read_range(&self, path: &str, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let end = offset + buf.len() as u64 - 1;
        let mut resp = self
            .client
            .get(self.url(path))
            .header(RANGE, format!("bytes={}-{}", offset, end))
            .basic_auth(&self.user, Some(&self.pass))
            .send()
            .map_err(|e| io::Error::new(io::ErrorKind::Other, format!("Range 请求失败:{e}")))?;
        let status = resp.status();
        if status != StatusCode::PARTIAL_CONTENT {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                format!("服务器未按 Range 返回(HTTP {})", status.as_u16()),
            ));
        }
        // 循环读满 buf(或到响应结束):resp.read 一次可能读不满。
        let mut filled = 0;
        while filled < buf.len() {
            match resp.read(&mut buf[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) => return Err(e),
            }
        }
        Ok(filled)
    }
}

/// WebDAV 远程文件作为 [`ByteSource`]:每次 `read_at` 即一次 HTTP Range 请求。
/// 无内部状态,可并发调用(并行预取多页,各自独立发 Range 请求)。
///
/// 特殊模式:当 `local_cache` 不为空时,读取操作从本地缓存文件读(用于不支持 Range 的服务器)。
pub struct WebDavFile {
    client: Arc<WebDavClient>,
    path: String,
    len: u64,
    local_cache: Option<std::sync::Mutex<std::fs::File>>,
}

impl WebDavFile {
    pub fn new(client: Arc<WebDavClient>, path: String, len: u64) -> Self {
        WebDavFile {
            client,
            path,
            len,
            local_cache: None,
        }
    }

    /// 包装本地文件缓存(用于不支持 Range 的服务器回退)。
    pub fn from_local(
        client: Arc<WebDavClient>,
        path: String,
        len: u64,
        cache_file: std::fs::File,
    ) -> Self {
        WebDavFile {
            client,
            path,
            len,
            local_cache: Some(std::sync::Mutex::new(cache_file)),
        }
    }
}

impl ByteSource for WebDavFile {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(local) = &self.local_cache {
            let f = local.lock().unwrap();
            #[cfg(windows)]
            {
                use std::os::windows::fs::FileExt;
                f.seek_read(buf, offset)
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::FileExt;
                f.read_at(buf, offset)
            }
            #[cfg(not(any(windows, unix)))]
            {
                use std::io::{Read, Seek, SeekFrom};
                f.seek(SeekFrom::Start(offset))?;
                f.read_exact(buf)?;
                Ok(buf.len())
            }
        } else {
            self.client.read_range(&self.path, offset, buf)
        }
    }
}

/// 提取 tag 本地名(去命名空间前缀,如 `d:response` → `response`)。
fn local_name(tag: &[u8]) -> String {
    let s = String::from_utf8_lossy(tag);
    s.rsplit(':').next().unwrap_or(&s).to_string()
}

/// 解析 PROPFIND 的 multistatus XML,提取条目列表。
fn parse_multistatus(xml: &str) -> Result<Vec<Entry>> {
    use quick_xml::events::Event;
    use quick_xml::Reader;

    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    #[derive(Default)]
    struct Cur {
        href: String,
        name: String,
        size: u64,
        is_dir: bool,
    }

    let mut entries = Vec::new();
    let mut cur: Option<Cur> = None;
    let mut field = String::new();
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = local_name(e.name().as_ref());
                match name.as_str() {
                    "response" => cur = Some(Cur::default()),
                    "href" | "displayname" | "getcontentlength" => field = name,
                    "collection" => {
                        if let Some(c) = cur.as_mut() {
                            c.is_dir = true;
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(e)) => {
                // 自闭合空元素:`<d:collection/>` 表示该条目是目录。
                if local_name(e.name().as_ref()) == "collection" {
                    if let Some(c) = cur.as_mut() {
                        c.is_dir = true;
                    }
                }
            }
            Ok(Event::End(e)) => {
                let name = local_name(e.name().as_ref());
                if name == "response" {
                    if let Some(c) = cur.take() {
                        let path = href_to_path(&c.href);
                        let name = if c.name.is_empty() {
                            path.trim_end_matches('/')
                                .rsplit('/')
                                .next()
                                .unwrap_or("")
                                .to_string()
                        } else {
                            c.name.clone()
                        };
                        entries.push(Entry {
                            name,
                            path,
                            is_dir: c.is_dir,
                            size: c.size,
                            mtime: 0,
                        });
                    }
                } else if name == field {
                    field.clear();
                }
            }
            Ok(Event::Text(e)) => {
                if let Some(c) = cur.as_mut() {
                    let raw = String::from_utf8_lossy(e.as_ref());
                    let text = quick_xml::escape::unescape(&raw)
                        .map(|c| c.into_owned())
                        .unwrap_or_else(|_| raw.into_owned());
                    match field.as_str() {
                        "href" => c.href = text,
                        "displayname" => c.name = text,
                        "getcontentlength" => c.size = text.trim().parse().unwrap_or(0),
                        _ => {}
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(anyhow!("解析 PROPFIND XML 失败:{e}")),
            _ => {}
        }
        buf.clear();
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn provider_tokens_are_origin_scoped() {
        let token = "abcdefghij0123456789_-";
        for (url, allowed) in [
            ("https://dav.jianguoyun.com/dav/", true),
            ("http://dav.jianguoyun.com/dav/", false),
            ("https://dav.jianguoyun.com.example.org/dav/", false),
            ("https://dav.jianguoyun.com:8443/dav/", false),
        ] {
            let c = WebDavClient::new(url, "", "").unwrap().0;
            assert_eq!(c.accepts_tag(token), allowed);
            assert!(c.accepts_tag("\"standard\""));
            for bad in [
                "*",
                "W/\"weak\"",
                "abcdefghij0123456789 ,",
                "abcdefghij0123456789*-",
            ] {
                assert!(!c.accepts_tag(bad));
            }
        }
    }
    #[test]
    #[ignore = "在线隔离验收，标准输入提供坚果云账号及应用密码，以冒号分隔"]
    fn jianguoyun_live_race() -> Result<()> {
        let mut input = String::new();
        std::io::stdin().read_line(&mut input)?;
        let (user, pass) = input.trim().split_once(':').context("缺少测试授权")?;
        let client =
            || WebDavClient::new("https://dav.jianguoyun.com/dav/", user, pass).map(|v| v.0);
        let a = client()?;
        let b = client()?;
        let dir = format!("CFL/rch-check-{:032x}", rand::random::<u128>());
        let path = format!("{dir}/manifest.json");
        let status = WebDavClient::sync_http()?
            .request(Method::from_bytes(b"MKCOL")?, a.url(&dir))
            .basic_auth(user, Some(pass))
            .send()?
            .status();
        anyhow::ensure!(status == StatusCode::CREATED, "隔离目录创建失败 {status}");
        println!("隔离目录 {dir}");
        let result = (|| -> Result<()> {
            let mut version = None;
            for round in 0..=2 {
                let left = format!("left-{round}");
                let right = format!("right-{round}");
                let gate = std::sync::Barrier::new(2);
                let (x, y) = std::thread::scope(|s| {
                    let worker = s.spawn(|| {
                        gate.wait();
                        a.conditional_put(&path, left.as_bytes(), version.as_deref())
                    });
                    gate.wait();
                    let y = b.conditional_put(&path, right.as_bytes(), version.as_deref());
                    (worker.join().unwrap(), y)
                });
                let (x, y) = (x?, y?);
                anyhow::ensure!(x != y, "竞争结果不唯一 {round}");
                let (body, tag) = a.versioned_get(&path)?.context("未读到提交结果")?;
                anyhow::ensure!(
                    body == if x { left.as_bytes() } else { right.as_bytes() },
                    "回读不符"
                );
                anyhow::ensure!(version.as_ref() != Some(&tag), "版本未变化");
                version = Some(tag);
                println!("第 {round} 轮唯一提交且回读一致");
            }
            let folder = format!("{dir}/library");
            let db = |id: &str| -> Result<rusqlite::Connection> {
                let conn = rusqlite::Connection::open_in_memory()?;
                crate::db::init_tables(&conn)?;
                conn.execute(
                    "INSERT INTO tags(id,name,created_at,updated_at,deleted) VALUES(?1,?1,1,10,0)",
                    [id],
                )?;
                Ok(conn)
            };
            let mut first = db("first")?;
            let mut second = db("second")?;
            for (conn, client, platform) in [(&mut first, &a, "a"), (&mut second, &b, "b")] {
                let outcome = crate::sync::sync_with_webdav(conn, client, &folder, platform)?;
                println!("{platform} 提交版本 {}", outcome.revision);
            }
            crate::sync::sync_with_webdav(&mut first, &a, &folder, "a")?;
            for conn in [&first, &second] {
                anyhow::ensure!(
                    conn.query_row(
                        "SELECT count(*) FROM tags WHERE id IN ('first','second') AND deleted=0",
                        [],
                        |r| r.get::<_, i64>(0)
                    )? == 2,
                    "双方记录未收敛"
                );
            }
            let preview = crate::sync::preview::preview_history(&a, &folder, &first, "tags", 1)?;
            anyhow::ensure!(
                preview.differences.iter().any(|row| row.key == "second"),
                "旧版本差异未展示"
            );
            println!("双库记录收敛且历史差异可读");
            Ok(())
        })();
        let cleanup = a.delete_file(&dir);
        cleanup?;
        anyhow::ensure!(a.versioned_get(&path)?.is_none(), "清理后仍能读取测试资源");
        result
    }

    const SAMPLE: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<d:multistatus xmlns:d="DAV:">
  <d:response>
    <d:href>/dav/comic/</d:href>
    <d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat>
  </d:response>
  <d:response>
    <d:href>/dav/comic/%E5%A4%8F%E7%9B%AE.cbz</d:href>
    <d:propstat><d:prop>
      <d:displayname>夏目.cbz</d:displayname>
      <d:getcontentlength>12345678</d:getcontentlength>
      <d:resourcetype/>
    </d:prop></d:propstat>
  </d:response>
  <d:response>
    <d:href>/dav/comic/sub/</d:href>
    <d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat>
  </d:response>
</d:multistatus>"#;

    #[test]
    fn parse_multistatus_works() {
        let entries = parse_multistatus(SAMPLE).unwrap();
        assert_eq!(entries.len(), 3);
        assert!(entries[0].is_dir);
        let f = entries.iter().find(|e| !e.is_dir).unwrap();
        assert_eq!(f.size, 12345678);
        assert_eq!(f.path, "/dav/comic/夏目.cbz"); // percent-decode 生效
        assert_eq!(f.name, "夏目.cbz");
        let dir_count = entries.iter().filter(|e| e.is_dir).count();
        assert_eq!(dir_count, 2);
    }

    #[test]
    fn encode_path_works() {
        assert_eq!(
            encode_path("/a b/夏目.cbz"),
            "/a%20b/%E5%A4%8F%E7%9B%AE.cbz"
        );
        assert_eq!(encode_path("/plain/name.cbz"), "/plain/name.cbz");
    }

    #[test]
    fn href_to_path_handles_full_url() {
        assert_eq!(
            href_to_path("https://nas.example.com/dav/a%20b.cbz"),
            "/dav/a b.cbz"
        );
        assert_eq!(href_to_path("/dav/x.cbz"), "/dav/x.cbz");
    }

    #[test]
    fn normalize_base_works() {
        assert_eq!(normalize_base(""), "");
        assert_eq!(normalize_base("/"), "");
        assert_eq!(normalize_base("/dav"), "/dav");
        assert_eq!(normalize_base("/dav/"), "/dav");
    }

    #[test]
    fn url_prepends_base_path_for_relative_paths() {
        let c = WebDavClient {
            client: reqwest::blocking::Client::new(),
            origin: "https://example.com".to_string(),
            base: normalize_base("/dav"),
            user: String::new(),
            pass: String::new(),
            capability: ServerCapability::default(),
        };
        assert_eq!(c.url("/RCH/sync"), "https://example.com/dav/RCH/sync");
        assert_eq!(c.url("RCH/sync"), "https://example.com/dav/RCH/sync");
        // 已含基础前缀不重复拼接。
        assert_eq!(c.url("/dav/RCH/sync"), "https://example.com/dav/RCH/sync");
        assert_eq!(c.url("/dav"), "https://example.com/dav");
        assert_eq!(c.url("/dav/"), "https://example.com/dav/");
        assert_eq!(
            c.url("/RCH/a b.cbz"),
            "https://example.com/dav/RCH/a%20b.cbz"
        );
    }

    #[test]
    fn url_keeps_relative_path_when_no_base() {
        for base in ["", "/"] {
            let c = WebDavClient {
                client: reqwest::blocking::Client::new(),
                origin: "https://example.com".to_string(),
                base: normalize_base(base),
                user: String::new(),
                pass: String::new(),
                capability: ServerCapability::default(),
            };
            assert_eq!(c.url("/RCH/sync"), "https://example.com/RCH/sync");
            assert_eq!(c.url("/dav/RCH/sync"), "https://example.com/dav/RCH/sync");
        }
    }
}

/// 一次性诊断（`#[ignore]`，不进 CI）：复现应用启动时的 WebDAV 会话建立，
/// 打印**真实错误原文**。
///
/// 为什么要它：应用侧只落安全字段（type / class / kind / msg_len），
/// 看不到 65 字符的具体文案 ✗。而在本机直接调用同一个 `WebDavClient::new` +
/// `check_and_probe`，就能拿到原文 —— 数据不出本机，凭据只在内存里、绝不打印。
///
/// 用法：
/// ```text
/// cd app/rust
/// cargo test --locked --lib webdav_session_probe -- --ignored --nocapture --test-threads=1
/// ```
/// 可用 `RCH_DB=<path>` 指定数据库（默认桌面端的 `D:/Documents/RCH/database.db`）。
/// 集合层 Range 探测的容忍状态码：405/501 与"文件是否支持 Range"无关。
fn range_probe_status_is_tolerable(status: u16) -> bool {
    matches!(status, 405 | 501)
}

#[cfg(test)]
mod webdav_session_probe {
    #[test]
    fn range_probe_tolerates_method_not_allowed_on_collections() {
        assert!(super::range_probe_status_is_tolerable(405));
        assert!(super::range_probe_status_is_tolerable(501));
        assert!(!super::range_probe_status_is_tolerable(401));
        assert!(!super::range_probe_status_is_tolerable(500));
    }

    #[test]
    #[ignore = "本机诊断用：需要真实书源数据库与局域网可达的 WebDAV 服务"]
    fn probe_real_webdav_session() {
        let db =
            std::env::var("RCH_DB").unwrap_or_else(|_| "D:/Documents/RCH/database.db".to_string());
        println!("db = {db}");
        let conn =
            rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .expect("打开数据库失败");
        let (url, user, pass): (String, String, String) = conn
            .query_row(
                "SELECT COALESCE(url,''), COALESCE(username,''), COALESCE(password,'')                  FROM book_sources WHERE type='webdav' LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .expect("没有 webdav 书源");
        // 只打印 URL 与凭据长度：URL 是局域网地址，不是秘密；密码绝不打印。
        println!("url = {url}");
        println!("user = {user} / password = <{} chars>", pass.len());

        let (mut client, root) = match super::WebDavClient::new(&url, &user, &pass) {
            Ok(v) => v,
            Err(e) => {
                println!("new() 失败: {e:?}");
                println!("new() 失败(显示): {e}");
                return;
            }
        };
        println!("new() 成功, root = {root}");
        match client.check_and_probe(&root) {
            Ok(()) => println!("check_and_probe 成功 —— 会话可正常建立(说明应用侧另有差异)"),
            Err(e) => {
                println!("check_and_probe 失败(debug): {e:?}");
                println!("check_and_probe 失败(显示): {e}");
            }
        }
    }
}
