//! 中国移动云盘（139 网盘）个人云 `personal_new` 书源。
//!
//! 协议参照 OpenList `drivers/139` 与社区 Rust 实现 `cloud139`（MIT）：
//! - 登录：手机「中国移动云盘」App 扫描网页版二维码（`qrcLogin` 深链），
//!   轮询 `/user/thirdlogin` 解密出账号 + 令牌，拼成 `Authorization`（等价于
//!   浏览器 F12 拿到的 `Basic` 后面的值）。不弹浏览器、不需要粘贴。
//! - 续期：`Authorization` 解码为 `pc:account:tokenInfo`，tokenInfo 含到期时间；
//!   临期通过 `tellin/authTokenRefresh.do` 换新 token。
//! - 路由：`qryRoutePolicy` 按账号返回当前个人云 host，动态解析并缓存。
//! - 列表：`POST {host}/file/list`，`pageCursor` 分页 100/页。
//! - 下载：`POST {host}/file/getDownloadUrl` 取临时直链（约 14 分钟），Range
//!   流式读取；非 206 时调用方回退整本 raw 缓存（同夸克）。
//! - 签名：`Mcloud-Sign` 对实际发送的 JSON 字符串计算（OpenList calSign）。

use super::singleflight::SingleFlight;
use super::{ByteSource, Entry, RateGate};
use super::quark::DownloadInfo;
use crate::remote_scan::adapter::{classify_range_probe_response, RangeProbe, RemoteScanError};
use crate::source::webdav::DownloadProgress;
use aes::Aes128;
use anyhow::{anyhow, bail, Context, Result};
use base64::Engine as _;
use cbc::cipher::{block_padding::Pkcs7, BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use md5::{Digest as Md5Digest, Md5};
use reqwest::blocking::{Client, RequestBuilder};
use reqwest::header::{HeaderName, HeaderValue, ACCEPT_ENCODING, RANGE};
use reqwest::StatusCode;
use rsa::pkcs8::DecodePublicKey;
use rsa::{Pkcs1v15Encrypt, RsaPublicKey};
use std::collections::HashMap;
use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const ROUTE_POLICY_URL: &str = "https://user-njs.yun.139.com/user/route/qryRoutePolicy";
const AUTH_TOKEN_REFRESH_URL: &str =
    "https://aas.caiyun.feixin.10086.cn:443/tellin/authTokenRefresh.do";
const QR_KEY_URL: &str = "https://yun.139.com/orchestration/auth-rebuild/key/v1.0/getRsaPublicKey";
const QR_LOGIN_URL: &str = "https://user-njs.yun.139.com/user/thirdlogin";
const QR_URL_PREFIX: &str = "https://yun.139.com/w/#/qrcLogin";
const QR_VERSION: &str = "7.18.3";
const API_VERSION: &str = "7.14.0";
const AUTH_KEY: &str = "UqEZkrjCKfa02pP6jntzFmkzOz86zHUC";
const DATA_KEY: &str = "qPqDw263XgFgL3u8";
const QR_LIFETIME_MS: i64 = 5 * 60 * 1000;
const UNKNOWN_CODE_LIMIT: u32 = 3;
const PAGE_SIZE: usize = 100;
const M139_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36";
const DEVICE_INFO: &str = "||9|7.14.0|chrome|120.0.0.0|||windows 10||zh-CN|||";
const PC_CLIENT_INFO: &str =
    "||13|7.14.0|chrome|120.0.0.0|||windows 10||zh-CN|||dW5kZWZpbmVk||";
const DLINK_TTL: Duration = Duration::from_secs(10 * 60);
const DLINK_CAPACITY: usize = 256;
const REFRESH_THRESHOLD_MS: i64 = 7 * 24 * 60 * 60 * 1000;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn http_client() -> Result<Client> {
    Client::builder()
        .timeout(Duration::from_secs(60))
        .connect_timeout(Duration::from_secs(10))
        .user_agent(M139_UA)
        .build()
        .context("创建移动云盘 HTTP 客户端失败")
}

fn md5_hex(data: &[u8]) -> String {
    let mut hasher = Md5::new();
    hasher.update(data);
    hex_lower(&hasher.finalize())
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{:02x}", b);
    }
    out
}

fn hex_upper(bytes: &[u8]) -> String {
    hex_lower(bytes).to_ascii_uppercase()
}

fn hex_decode(text: &str) -> Result<Vec<u8>> {
    if text.len() % 2 != 0 {
        bail!("十六进制数据长度无效");
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    let bytes = text.as_bytes();
    for pair in bytes.chunks_exact(2) {
        let hi = (pair[0] as char).to_digit(16);
        let lo = (pair[1] as char).to_digit(16);
        match (hi, lo) {
            (Some(hi), Some(lo)) => out.push(((hi << 4) | lo) as u8),
            _ => bail!("十六进制数据无效"),
        }
    }
    Ok(out)
}

fn random_alnum(len: usize) -> String {
    use rand::Rng;
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut rng = rand::thread_rng();
    let mut out = String::with_capacity(len);
    for _ in 0..len {
        out.push(ALPHABET[rng.gen_range(0..ALPHABET.len())] as char);
    }
    out
}

fn random_hex(bytes: usize) -> String {
    use rand::RngCore;
    let mut buf = vec![0u8; bytes];
    rand::thread_rng().fill_bytes(&mut buf);
    hex_lower(&buf)
}

fn js_encode_uri_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for &b in value.as_bytes() {
        let allowed = b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')');
        if allowed {
            out.push(b as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "%{:02X}", b);
        }
    }
    out
}

/// OpenList/cloud139 的 `calSign`：签名对象是**实际发送的 JSON 字符串**。
pub(crate) fn calc_sign(body: &str, ts: &str, nonce: &str) -> String {
    let encoded = js_encode_uri_component(body);
    let mut chars: Vec<u8> = encoded.bytes().collect();
    chars.sort_unstable();
    let sorted = String::from_utf8(chars).unwrap_or_default();
    let b64 = base64::engine::general_purpose::STANDARD.encode(sorted.as_bytes());
    let hash1 = md5_hex(b64.as_bytes());
    let hash2 = md5_hex(format!("{ts}:{nonce}").as_bytes());
    md5_hex(format!("{hash1}{hash2}").as_bytes()).to_ascii_uppercase()
}

fn sign_header(body: &str) -> String {
    let ts = chrono::Local::now()
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let nonce = random_alnum(16);
    format!("{ts},{nonce},{}", calc_sign(body, &ts, &nonce))
}

fn insert_headers(req: RequestBuilder, pairs: &[(String, String)]) -> RequestBuilder {
    let mut out = req;
    for (k, v) in pairs {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            out = out.header(name, value);
        }
    }
    out
}

fn web_header_pairs(version: &str, device_info: &str) -> Vec<(String, String)> {
    vec![
        ("accept".into(), "application/json, text/plain, */*".into()),
        ("mcloud-channel".into(), "1000101".into()),
        ("mcloud-client".into(), "10701".into()),
        ("mcloud-version".into(), version.into()),
        ("origin".into(), "https://yun.139.com".into()),
        ("referer".into(), "https://yun.139.com/".into()),
        ("x-deviceinfo".into(), device_info.into()),
        ("x-huawei-channelsrc".into(), "10000034".into()),
        ("x-inner-ntwk".into(), "2".into()),
        ("x-m4c-caller".into(), "PC".into()),
        ("x-m4c-src".into(), "10002".into()),
        ("inner-hcy-router-https".into(), "1".into()),
        ("user-agent".into(), M139_UA.into()),
    ]
}

fn qr_header_pairs(device_id: &str, skey: &str, sign: &str) -> Vec<(String, String)> {
    let device_info = format!("||9|{QR_VERSION}|edge||{device_id}||windows 10||zh-CN|||");
    let client_info = format!("{device_info}ZWRnZQ==||");
    let mut pairs = web_header_pairs(QR_VERSION, &device_info);
    pairs.extend([
        ("content-type".into(), "application/json;charset=UTF-8".into()),
        ("caller".into(), "web".into()),
        ("cms-device".into(), "default".into()),
        ("mcloud-route".into(), "001".into()),
        ("x-yun-api-version".into(), "v1".into()),
        ("x-yun-app-channel".into(), "10000034".into()),
        ("x-yun-channel-source".into(), "10000034".into()),
        ("x-yun-module-type".into(), "100".into()),
        ("x-yun-svc-type".into(), "1".into()),
        ("x-yun-client-info".into(), client_info),
        ("x-svctype".into(), "1".into()),
        ("mcloud-skey".into(), skey.into()),
        ("mcloud-sign".into(), sign.into()),
    ]);
    pairs
}

fn personal_header_pairs(
    version: &str,
    device_info: &str,
    authorization: &str,
    ts: &str,
    nonce: &str,
    sign: &str,
) -> Vec<(String, String)> {
    let mut pairs = web_header_pairs(version, device_info);
    pairs.extend([
        ("content-type".into(), "application/json".into()),
        ("caller".into(), "web".into()),
        ("cms-device".into(), "default".into()),
        ("mcloud-route".into(), "001".into()),
        ("x-yun-api-version".into(), "v1".into()),
        ("x-yun-app-channel".into(), "10000034".into()),
        ("x-yun-channel-source".into(), "10000034".into()),
        ("x-yun-client-info".into(), PC_CLIENT_INFO.into()),
        ("x-yun-module-type".into(), "100".into()),
        ("x-yun-svc-type".into(), "1".into()),
        ("x-svctype".into(), "1".into()),
        ("authorization".into(), format!("Basic {authorization}")),
        ("mcloud-sign".into(), format!("{ts},{nonce},{sign}")),
    ]);
    pairs
}

fn route_header_pairs(authorization: &str, ts: &str, nonce: &str, sign: &str) -> Vec<(String, String)> {
    let mut pairs = web_header_pairs(API_VERSION, DEVICE_INFO);
    pairs.extend([
        ("content-type".into(), "application/json;charset=UTF-8".into()),
        ("x-svctype".into(), "1".into()),
        ("authorization".into(), format!("Basic {authorization}")),
        ("mcloud-sign".into(), format!("{ts},{nonce},{sign}")),
    ]);
    pairs
}

fn aes_cbc_encrypt_b64(plain: &[u8], key: &[u8]) -> Result<String> {
    use rand::RngCore;
    let mut iv = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut iv);
    let cipher = cbc::Encryptor::<aes::Aes256>::new_from_slices(key, &iv)
        .map_err(|_| anyhow!("AES 参数无效"))?;
    let mut body = cipher.encrypt_padded_vec_mut::<Pkcs7>(plain);
    let mut out = Vec::with_capacity(16 + body.len());
    out.extend_from_slice(&iv);
    out.append(&mut body);
    Ok(base64::engine::general_purpose::STANDARD.encode(out))
}

fn aes_cbc_decrypt_b64(text: &str, key: &[u8]) -> Result<Vec<u8>> {
    let raw = base64::engine::general_purpose::STANDARD
        .decode(text.trim())
        .context("响应 Base64 解码失败")?;
    if raw.len() < 32 {
        bail!("响应密文长度无效");
    }
    let (iv, body) = raw.split_at(16);
    let decryptor = cbc::Decryptor::<aes::Aes256>::new_from_slices(key, iv)
        .map_err(|_| anyhow!("AES 参数无效"))?;
    let plain = decryptor
        .decrypt_padded_vec_mut::<Pkcs7>(body)
        .map_err(|_| anyhow!("响应 AES 解密失败"))?;
    Ok(plain)
}

fn aes_ecb_decrypt_hex(hex_text: &str, key: &[u8; 16]) -> Result<Vec<u8>> {
    use aes::cipher::{BlockDecrypt, KeyInit};
    let raw = hex_decode(hex_text.trim())?;
    if raw.is_empty() || raw.len() % 16 != 0 {
        bail!("登录响应密文长度无效");
    }
    let mut data = raw;
    let cipher = Aes128::new_from_slice(key).map_err(|_| anyhow!("AES-128 密钥无效"))?;
    for chunk in data.chunks_exact_mut(16) {
        let block = aes::cipher::generic_array::GenericArray::from_mut_slice(chunk);
        cipher.decrypt_block(block);
    }
    let pad = *data.last().unwrap_or(&0) as usize;
    if pad == 0 || pad > 16 || pad > data.len() || data[data.len() - pad..].iter().any(|b| *b as usize != pad) {
        bail!("登录响应填充无效");
    }
    data.truncate(data.len() - pad);
    Ok(data)
}

fn parse_envelope(text: &str) -> Result<serde_json::Value> {
    let raw = text.trim();
    if raw.starts_with('{') {
        return serde_json::from_str(raw).context("解析移动云盘响应 JSON 失败");
    }
    let plain = aes_cbc_decrypt_b64(raw, AUTH_KEY.as_bytes())?;
    serde_json::from_slice(&plain).context("解析移动云盘加密响应失败")
}

fn sha1_upper(text: &str) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, text.as_bytes());
    hex_upper(digest.as_ref())
}

// ============================================================
// 账号 Authorization 解析与续期
// ============================================================

#[derive(Debug, Clone)]
struct AuthState {
    /// 不含 `Basic ` 前缀的 Base64 串：base64("pc:<account>:<tokenInfo>")。
    authorization: String,
    account: String,
    token_info: String,
    expire_at_ms: i64,
}

impl AuthState {
    fn parse(raw: &str) -> Result<Self> {
        let trimmed = raw.trim();
        let trimmed = trimmed
            .strip_prefix("Basic ")
            .or_else(|| trimmed.strip_prefix("basic "))
            .unwrap_or(trimmed)
            .trim();
        if trimmed.is_empty() {
            bail!("移动云盘登录信息为空，请重新扫码登录");
        }
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(trimmed)
            .context("移动云盘登录信息格式无效，请重新扫码登录")?;
        let text = String::from_utf8(decoded).context("移动云盘登录信息编码无效")?;
        let mut parts = text.splitn(3, ':');
        let _prefix = parts.next().unwrap_or_default();
        let account = parts.next().unwrap_or_default().trim().to_string();
        let token_info = parts.next().unwrap_or_default().to_string();
        if account.is_empty() || token_info.is_empty() {
            bail!("移动云盘登录信息不完整，请重新扫码登录");
        }
        let expire_at_ms = parse_token_expiry(&token_info).unwrap_or(0);
        Ok(Self {
            authorization: trimmed.to_string(),
            account,
            token_info,
            expire_at_ms,
        })
    }

    fn needs_refresh(&self, now: i64) -> bool {
        self.expire_at_ms <= 0 || self.expire_at_ms - now <= REFRESH_THRESHOLD_MS
    }

    fn is_expired(&self, now: i64) -> bool {
        self.expire_at_ms > 0 && self.expire_at_ms <= now
    }
}

fn parse_token_expiry(token_info: &str) -> Option<i64> {
    let parts: Vec<&str> = token_info.split('|').collect();
    if parts.len() < 4 {
        return None;
    }
    parts[3].trim().parse::<i64>().ok()
}

fn authorization_from_token(account: &str, token_info: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(format!("pc:{account}:{token_info}"))
}

fn xml_tag(text: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = text.find(&open)? + open.len();
    let rest = &text[start..];
    let end = rest.find(&close)?;
    Some(rest[..end].trim().to_string())
}

fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

// ============================================================
// 扫码登录（网页版 qrcLogin 深链 + /user/thirdlogin 轮询）
// ============================================================

#[derive(Debug, Clone)]
pub struct QrStartInfo {
    pub token: String,
    pub qrcode: String,
    pub expires_at_ms: i64,
}

#[derive(Debug, Clone)]
pub struct QrPollInfo {
    pub status: i32,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct QrLoginInfo {
    pub authorization: String,
    pub account: String,
}

struct QrSession {
    sid: String,
    device_id: String,
    skey: String,
    aes_key: Vec<u8>,
    expires_at_ms: i64,
    unknown_streak: u32,
    login: Option<QrLoginInfo>,
}

fn qr_sessions() -> &'static Mutex<HashMap<String, QrSession>> {
    static SESSIONS: OnceLock<Mutex<HashMap<String, QrSession>>> = OnceLock::new();
    SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 兼容 rand_core 0.10（rsa 0.10 使用）的系统随机源适配器。
struct RingRng;

impl rsa::rand_core::TryRng for RingRng {
    type Error = std::convert::Infallible;

    fn try_next_u32(&mut self) -> std::result::Result<u32, Self::Error> {
        let mut buf = [0u8; 4];
        let _ = ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut buf);
        Ok(u32::from_le_bytes(buf))
    }

    fn try_next_u64(&mut self) -> std::result::Result<u64, Self::Error> {
        let mut buf = [0u8; 8];
        let _ = ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut buf);
        Ok(u64::from_le_bytes(buf))
    }

    fn try_fill_bytes(&mut self, dst: &mut [u8]) -> std::result::Result<(), Self::Error> {
        let _ = ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), dst);
        Ok(())
    }
}

impl rsa::rand_core::TryCryptoRng for RingRng {}

pub fn qr_start() -> Result<QrStartInfo> {
    let client = http_client()?;
    let device_id = random_hex(16);
    let sid = random_alnum(16);

    let key_body = r#"{"clientCode":"10701","type":1}"#;
    let key_sign = sign_header(key_body);
    let pairs = qr_header_pairs(&device_id, "", &key_sign);
    let req = insert_headers(client.post(QR_KEY_URL), &pairs).body(key_body);
    let resp = req.send().context("请求移动云盘扫码公钥失败")?;
    let text = resp.text().unwrap_or_default();
    let doc: serde_json::Value =
        serde_json::from_str(&text).context("解析移动云盘扫码公钥响应失败")?;
    let public_key_b64 = doc
        .get("data")
        .and_then(|d| d.get("publicKey"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if public_key_b64.is_empty() {
        bail!("没能从移动云盘拿到登录公钥，请稍后重试");
    }
    let wrapped: String = public_key_b64
        .as_bytes()
        .chunks(64)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect::<Vec<_>>()
        .join("\n");
    let pem = format!("-----BEGIN PUBLIC KEY-----\n{wrapped}\n-----END PUBLIC KEY-----");
    let public_key = RsaPublicKey::from_public_key_pem(&pem)
        .map_err(|_| anyhow!("移动云盘登录公钥格式无效，可能接口已变更"))?;

    let aes_key = random_alnum(16);
    let mut rng = RingRng;
    let encrypted = public_key
        .encrypt(&mut rng, Pkcs1v15Encrypt, aes_key.as_bytes())
        .map_err(|_| anyhow!("移动云盘登录公钥加密失败"))?;
    let skey = base64::engine::general_purpose::STANDARD.encode(encrypted);

    let qrcode = format!("{QR_URL_PREFIX}?sID={sid}&dID={device_id}&cType=9");
    let expires_at_ms = now_ms() + QR_LIFETIME_MS;
    let token = random_hex(24);
    {
        let mut map = qr_sessions().lock().unwrap();
        // 清理过期/历史会话，限制内存里的敏感态数量。
        let now = now_ms();
        map.retain(|_, s| s.expires_at_ms > now && s.login.is_none());
        while map.len() >= 8 {
            if let Some(key) = map.keys().next().cloned() {
                map.remove(&key);
            } else {
                break;
            }
        }
        map.insert(
            token.clone(),
            QrSession {
                sid,
                device_id,
                skey,
                aes_key: aes_key.into_bytes(),
                expires_at_ms,
                unknown_streak: 0,
                login: None,
            },
        );
    }
    Ok(QrStartInfo {
        token,
        qrcode,
        expires_at_ms,
    })
}

fn qr_map_code(code: &str, message: &str, unknown_streak: u32) -> (i32, String, u32, bool) {
    match code {
        "200059541" => (
            0,
            if message.is_empty() {
                "等待手机扫码".into()
            } else {
                message.to_string()
            },
            0,
            false,
        ),
        "200059548" => (1, "已扫码，请在手机上确认登录".into(), 0, false),
        "200059542" => (3, "二维码已过期，请重新生成".into(), 0, true),
        "200059549" => (4, "手机上取消了登录".into(), 0, true),
        "200059543" | "200059545" | "200059546" | "200059547" => {
            (-1, "扫码登录失败，请重新生成二维码".into(), 0, true)
        }
        _ => {
            let streak = unknown_streak.saturating_add(1);
            if streak >= UNKNOWN_CODE_LIMIT {
                (-1, "扫码登录失败，请重新生成二维码".into(), 0, true)
            } else {
                (
                    0,
                    if message.is_empty() {
                        "等待手机扫码".into()
                    } else {
                        message.to_string()
                    },
                    streak,
                    false,
                )
            }
        }
    }
}

fn decode_login_success(doc: &serde_json::Value) -> Option<QrLoginInfo> {
    let data = doc.get("data")?;
    let inner: serde_json::Value = if let Some(text) = data.as_str() {
        let plain = aes_ecb_decrypt_hex(text, DATA_KEY.as_bytes().try_into().ok()?).ok()?;
        serde_json::from_slice(&plain).ok()?
    } else if data.is_object() {
        data.clone()
    } else {
        return None;
    };
    let pick = |keys: &[&str]| -> String {
        for key in keys {
            if let Some(value) = inner.get(*key) {
                if let Some(s) = value.as_str() {
                    if !s.trim().is_empty() {
                        return s.trim().to_string();
                    }
                } else if let Some(n) = value.as_i64() {
                    return n.to_string();
                }
            }
        }
        String::new()
    };
    let account = pick(&["account", "simplifyAccount", "userName", "msisdn"]);
    let mut token = pick(&["authToken", "token", "authorization"]);
    if token.to_ascii_lowercase().starts_with("basic ") {
        token = token[6..].trim().to_string();
    }
    if let Some(rest) = token.strip_prefix("pc:") {
        token = rest.to_string();
    }
    if account.is_empty() || token.is_empty() {
        return None;
    }
    Some(QrLoginInfo {
        authorization: authorization_from_token(&account, &token),
        account,
    })
}

pub fn qr_poll(token: &str) -> Result<QrPollInfo> {
    let (sid, device_id, skey, unknown_streak) = {
        let map = qr_sessions().lock().unwrap();
        let Some(session) = map.get(token) else {
            return Ok(QrPollInfo {
                status: 4,
                message: "这次扫码已经结束".into(),
            });
        };
        if session.login.is_some() {
            return Ok(QrPollInfo {
                status: 2,
                message: "登录成功".into(),
            });
        }
        if now_ms() > session.expires_at_ms {
            return Ok(QrPollInfo {
                status: 3,
                message: "二维码已过期，请重新生成".into(),
            });
        }
        if session.skey.is_empty() || session.aes_key.is_empty() {
            return Ok(QrPollInfo {
                status: 4,
                message: "这次扫码已经结束".into(),
            });
        }
        (
            session.sid.clone(),
            session.device_id.clone(),
            session.skey.clone(),
            session.unknown_streak,
        )
    };

    let secinfo = sha1_upper(&format!("fetion.com.cn:{sid}"));
    let plain = format!(
        r#"{{"msisdn":"","random":"","dycpwd":"{sid}","cpid":292,"clienttype":670,"version":"mCloud_4.3.0_536","pintype":21,"secinfo":"{secinfo}","loginMode":"0","extInfo":{{}}}}"#
    );
    let body = match aes_cbc_encrypt_b64(plain.as_bytes(), AUTH_KEY.as_bytes()) {
        Ok(b) => b,
        Err(_) => {
            return Ok(QrPollInfo {
                status: -1,
                message: "扫码登录失败，请重新生成二维码".into(),
            })
        }
    };
    let sign = sign_header(&plain);
    let client = http_client()?;
    let mut pairs = qr_header_pairs(&device_id, &skey, &sign);
    pairs.push(("hcy-cool-flag".into(), "1".into()));
    let req = insert_headers(client.post(QR_LOGIN_URL), &pairs).body(body);
    let response = match req.send() {
        Ok(r) => r,
        Err(_) => {
            return Ok(QrPollInfo {
                status: 0,
                message: "网络不太好，正在重试…".into(),
            })
        }
    };
    let text = response.text().unwrap_or_default();
    let doc = match parse_envelope(&text) {
        Ok(d) => d,
        Err(_) => {
            return Ok(QrPollInfo {
                status: 0,
                message: "等待手机扫码".into(),
            })
        }
    };

    if doc.get("success").and_then(|v| v.as_bool()) == Some(true) {
        if let Some(login) = decode_login_success(&doc) {
            let mut map = qr_sessions().lock().unwrap();
            if let Some(session) = map.get_mut(token) {
                session.login = Some(login);
                session.skey.clear();
                session.aes_key.clear();
                session.unknown_streak = 0;
            }
            return Ok(QrPollInfo {
                status: 2,
                message: "登录成功".into(),
            });
        }
        return Ok(QrPollInfo {
            status: -1,
            message: "登录成功但没能解析出凭据，请重试".into(),
        });
    }

    let code = doc
        .get("code")
        .map(|v| {
            v.as_str()
                .map(|s| s.to_string())
                .unwrap_or_else(|| v.to_string())
        })
        .unwrap_or_default();
    let message = doc
        .get("message")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let (status, message, streak, clear) = qr_map_code(&code, message, unknown_streak);
    {
        let mut map = qr_sessions().lock().unwrap();
        if let Some(session) = map.get_mut(token) {
            session.unknown_streak = streak;
            if clear {
                session.skey.clear();
                session.aes_key.clear();
            }
        }
    }
    Ok(QrPollInfo { status, message })
}

pub fn qr_take_login(token: &str) -> Result<QrLoginInfo> {
    let mut map = qr_sessions().lock().unwrap();
    let Some(session) = map.remove(token) else {
        bail!("扫码会话已结束，请重新生成二维码");
    };
    session
        .login
        .ok_or_else(|| anyhow!("扫码尚未完成登录，请确认手机已点击登录"))
}

pub fn qr_cancel(token: &str) {
    let mut map = qr_sessions().lock().unwrap();
    if let Some(mut session) = map.remove(token) {
        session.skey.clear();
        session.aes_key.clear();
        session.login = None;
    }
}

// ============================================================
// Mobile139Client
// ============================================================

fn api_version() -> &'static str {
    API_VERSION
}

fn normalize_root(root: &str) -> String {
    let trimmed = root.trim();
    if trimmed.is_empty() {
        "/".to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn origin_for_root(root: &str) -> String {
    format!("139:{}", normalize_root(root))
}

fn map_m139_error(code: &str, message: &str) -> String {
    let lower = message.to_ascii_lowercase();
    if code == "401"
        || code == "12002"
        || code == "110044"
        || lower.contains("登录")
        || lower.contains("token")
        || lower.contains("失效")
        || lower.contains("鉴权")
        || lower.contains("auth")
    {
        return "移动云盘登录已失效，请重新扫码登录".to_string();
    }
    if message.is_empty() {
        format!("移动云盘 API 错误({code})")
    } else {
        format!("移动云盘 API 错误({code}): {message}")
    }
}

fn is_auth_error(status: u16, code: &str, message: &str) -> bool {
    if status == 401 {
        return true;
    }
    let lower = message.to_ascii_lowercase();
    matches!(code, "401" | "12002" | "110044" | "130090")
        || lower.contains("登录")
        || lower.contains("失效")
        || lower.contains("鉴权")
        || lower.contains("token")
}

pub struct Mobile139Client {
    client: Client,
    auth: Mutex<AuthState>,
    root: String,
    gate: RateGate,
    host: Mutex<Option<String>>,
    names: Mutex<HashMap<String, String>>,
    sizes: Mutex<HashMap<String, u64>>,
    dlinks: Mutex<DlinkCache>,
    dlink_flight: SingleFlight<String, std::result::Result<DownloadInfo, String>>,
    auth_epoch: AtomicU64,
}

#[derive(Default)]
struct DlinkCache {
    entries: HashMap<String, CachedDlink>,
    seq: u64,
}

#[derive(Clone)]
struct CachedDlink {
    info: DownloadInfo,
    fetched_at: Instant,
    auth_epoch: u64,
    seq: u64,
}

impl DlinkCache {
    fn get(&mut self, fid: &str, epoch: u64) -> Option<DownloadInfo> {
        let expired = {
            let entry = self.entries.get(fid)?;
            entry.auth_epoch != epoch || entry.fetched_at.elapsed() >= DLINK_TTL
        };
        if expired {
            self.entries.remove(fid);
            return None;
        }
        let info = self.entries.get(fid)?.info.clone();
        self.seq += 1;
        let seq = self.seq;
        if let Some(entry) = self.entries.get_mut(fid) {
            entry.seq = seq;
        }
        Some(info)
    }

    fn put(&mut self, fid: &str, info: DownloadInfo, epoch: u64) {
        self.seq += 1;
        let seq = self.seq;
        self.entries.insert(
            fid.to_string(),
            CachedDlink {
                info,
                fetched_at: Instant::now(),
                auth_epoch: epoch,
                seq,
            },
        );
        while self.entries.len() > DLINK_CAPACITY {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.seq)
                .map(|(fid, _)| fid.clone())
            else {
                break;
            };
            self.entries.remove(&oldest);
        }
    }

    fn invalidate(&mut self, fid: &str) {
        self.entries.remove(fid);
    }
}

impl Mobile139Client {
    pub fn new(authorization: &str, root: &str) -> Result<Self> {
        let auth = AuthState::parse(authorization)?;
        let client = Mobile139Client {
            client: http_client()?,
            auth: Mutex::new(auth),
            root: normalize_root(root),
            gate: RateGate::fixed_interval("139.api", 1.5),
            host: Mutex::new(None),
            names: Mutex::new(HashMap::new()),
            sizes: Mutex::new(HashMap::new()),
            dlinks: Mutex::new(DlinkCache::default()),
            dlink_flight: SingleFlight::new(),
            auth_epoch: AtomicU64::new(0),
        };
        client.ensure_fresh_auth()?;
        Ok(client)
    }

    pub fn origin(&self) -> String {
        format!("139:{}", self.root)
    }

    pub fn root(&self) -> &str {
        &self.root
    }

    pub fn authorization(&self) -> String {
        self.auth.lock().unwrap().authorization.clone()
    }

    fn ensure_fresh_auth(&self) -> Result<()> {
        let (needs_refresh, expired, account) = {
            let auth = self.auth.lock().unwrap();
            (
                auth.needs_refresh(now_ms()),
                auth.is_expired(now_ms()),
                auth.account.clone(),
            )
        };
        if !needs_refresh {
            return Ok(());
        }
        match self.refresh_authorization() {
            Ok(_) => Ok(()),
            Err(error) => {
                if expired {
                    bail!("移动云盘登录已失效，请重新扫码登录（{account}）：{error}");
                }
                // 尚未过期（只是临期续期失败，可能临时网络问题）：继续用旧 token，
                // 过期后接口会报鉴权失败，再提示重新扫码。
                tracing::warn!("移动云盘 token 续期失败（仍可继续使用）：{error}");
                Ok(())
            }
        }
    }

    fn refresh_authorization(&self) -> Result<String> {
        let (account, token_info) = {
            let auth = self.auth.lock().unwrap();
            (auth.account.clone(), auth.token_info.clone())
        };
        let body = format!(
            "<root><token>{}</token><account>{}</account><clienttype>656</clienttype></root>",
            xml_escape(&token_info),
            xml_escape(&account)
        );
        let resp = self
            .client
            .post(AUTH_TOKEN_REFRESH_URL)
            .header("content-type", "application/xml;charset=UTF-8")
            .header("referer", "https://yun.139.com/")
            .body(body)
            .send()
            .context("移动云盘 token 续期请求失败")?;
        let text = resp.text().unwrap_or_default();
        let ret = xml_tag(&text, "return").unwrap_or_default();
        let new_token = xml_tag(&text, "token").unwrap_or_default();
        if ret != "0" || new_token.trim().is_empty() {
            let desc = xml_tag(&text, "desc").unwrap_or_default();
            bail!("token 续期返回异常({ret} {desc})");
        }
        let new_authorization = authorization_from_token(&account, &new_token);
        let expire_at_ms =
            parse_token_expiry(&new_token).unwrap_or_else(|| now_ms() + 25 * 24 * 3600 * 1000);
        {
            let mut auth = self.auth.lock().unwrap();
            auth.authorization = new_authorization.clone();
            auth.token_info = new_token;
            auth.expire_at_ms = expire_at_ms;
            self.auth_epoch.fetch_add(1, Ordering::SeqCst);
        }
        Ok(new_authorization)
    }

    fn resolve_host(&self) -> Result<String> {
        if let Some(host) = self.host.lock().unwrap().clone() {
            return Ok(host);
        }
        let account = self.auth.lock().unwrap().account.clone();
        let mut refreshed = false;
        loop {
            let authorization = self.authorization();
            let body_value = serde_json::json!({
                "userInfo": {
                    "userType": 1,
                    "accountType": 1,
                    "accountName": account,
                },
                "modAddrType": 1,
            });
            let body = serde_json::to_string(&body_value)?;
            let ts = chrono::Local::now()
                .format("%Y-%m-%d %H:%M:%S")
                .to_string();
            let nonce = random_alnum(16);
            let sign = calc_sign(&body, &ts, &nonce);
            let pairs = route_header_pairs(&authorization, &ts, &nonce, &sign);
            let gate = self.gate.enter();
            crate::source::record_gate_wait(self.gate.channel(), gate.waited_us());
            let resp = insert_headers(self.client.post(ROUTE_POLICY_URL), &pairs)
                .header(ACCEPT_ENCODING, "identity")
                .body(body)
                .send()
                .context("移动云盘路由请求失败")?;
            let status = resp.status().as_u16();
            let text = resp.text().unwrap_or_default();
            drop(gate);
            if status == 401 && !refreshed {
                self.refresh_authorization()?;
                refreshed = true;
                continue;
            }
            let doc: serde_json::Value =
                serde_json::from_str(&text).context("解析移动云盘路由响应失败")?;
            if doc.get("success").and_then(|v| v.as_bool()) != Some(true) {
                let code = doc
                    .get("code")
                    .map(|v| v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()))
                    .unwrap_or_default();
                let message = doc
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                if !refreshed && is_auth_error(status, &code, message) {
                    self.refresh_authorization()?;
                    refreshed = true;
                    continue;
                }
                bail!("{}", map_m139_error(&code, message));
            }
            let host = doc
                .get("data")
                .and_then(|d| d.get("routePolicyList"))
                .and_then(|v| v.as_array())
                .and_then(|list| {
                    list.iter().find_map(|item| {
                        let mod_name = item.get("modName").and_then(|v| v.as_str())?;
                        if mod_name == "personal" {
                            item.get("httpsUrl")
                                .and_then(|v| v.as_str())
                                .map(|s| s.trim_end_matches('/').to_string())
                        } else {
                            None
                        }
                    })
                })
                .unwrap_or_default();
            if host.is_empty() {
                bail!("移动云盘未返回个人云服务地址，请稍后重试");
            }
            *self.host.lock().unwrap() = Some(host.clone());
            return Ok(host);
        }
    }

    fn personal_post(&self, path: &str, body_value: serde_json::Value) -> Result<String> {
        let mut refreshed = false;
        loop {
            let host = self.resolve_host()?;
            let authorization = self.authorization();
            let body = serde_json::to_string(&body_value)?;
            let ts = chrono::Local::now()
                .format("%Y-%m-%d %H:%M:%S")
                .to_string();
            let nonce = random_alnum(16);
            let sign = calc_sign(&body, &ts, &nonce);
            let pairs = personal_header_pairs(
                api_version(),
                DEVICE_INFO,
                &authorization,
                &ts,
                &nonce,
                &sign,
            );
            let gate = self.gate.enter();
            crate::source::record_gate_wait(self.gate.channel(), gate.waited_us());
            let resp = insert_headers(self.client.post(format!("{host}{path}")), &pairs)
                .header(ACCEPT_ENCODING, "identity")
                .body(body)
                .send()
                .with_context(|| format!("移动云盘请求失败 {path}"))?;
            let status = resp.status().as_u16();
            let text = resp.text().unwrap_or_default();
            drop(gate);
            if !(200..300).contains(&status) {
                if !refreshed && is_auth_error(status, "", &text) {
                    self.refresh_authorization()?;
                    refreshed = true;
                    continue;
                }
                bail!(
                    "移动云盘 API HTTP {status}: {}",
                    text.chars().take(200).collect::<String>()
                );
            }
            let doc: serde_json::Value =
                serde_json::from_str(&text).context("解析移动云盘 API 响应失败")?;
            if doc.get("success").and_then(|v| v.as_bool()) != Some(true) {
                let code = doc
                    .get("code")
                    .map(|v| v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()))
                    .unwrap_or_default();
                let message = doc
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                if !refreshed && is_auth_error(status, &code, message) {
                    self.refresh_authorization()?;
                    refreshed = true;
                    *self.host.lock().unwrap() = None;
                    continue;
                }
                bail!("{}", map_m139_error(&code, message));
            }
            return Ok(text);
        }
    }

    pub fn check(&self) -> Result<()> {
        let _ = self.list(&self.root)?;
        Ok(())
    }

    /// One page of `/file/list`.  `cursor` is the provider's `pageCursor`
    /// (empty for the first page); a repeated or missing next cursor ends
    /// the page sequence (the caller records that termination as unverified
    /// when the cursor was not a clean end).
    pub fn list_page(
        &self,
        file_id: &str,
        cursor: Option<&str>,
    ) -> Result<(Vec<Entry>, Option<String>, bool)> {
        let parent = if file_id.trim().is_empty() {
            "/"
        } else {
            file_id.trim()
        };
        let cursor = cursor.unwrap_or("").to_string();
        let body = serde_json::json!({
            "imageThumbnailStyleList": ["Small", "Large"],
            "orderBy": "updated_at",
            "orderDirection": "DESC",
            "pageInfo": {"pageCursor": cursor, "pageSize": PAGE_SIZE},
            "parentFileId": parent,
        });
        let text = self.personal_post("/file/list", body)?;
        let doc: serde_json::Value =
            serde_json::from_str(&text).context("解析移动云盘文件列表失败")?;
        let data = doc.get("data");
        let items = data
            .and_then(|d| d.get("items"))
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let next = data
            .and_then(|d| d.get("nextPageCursor"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        {
            let mut names = self.names.lock().unwrap();
            let mut sizes = self.sizes.lock().unwrap();
            for item in &items {
                let Some(fid) = item.get("fileId").and_then(|v| v.as_str()) else {
                    continue;
                };
                let name = item
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                if !name.is_empty() {
                    names.insert(fid.to_string(), name);
                }
                let size = item.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
                sizes.insert(fid.to_string(), size);
            }
        }
        let mut entries = Vec::new();
        for item in items {
            let Some(fid) = item.get("fileId").and_then(|v| v.as_str()) else {
                continue;
            };
            let name = item
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let kind = item.get("type").and_then(|v| v.as_str()).unwrap_or("file");
            let is_dir = kind == "folder";
            let size = item.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
            let mtime = item
                .get("updatedAt")
                .and_then(|v| v.as_str())
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.timestamp())
                .unwrap_or(0);
            entries.push(Entry {
                name,
                path: fid.to_string(),
                is_dir,
                size,
                mtime,
            });
        }
        if next.is_empty() {
            return Ok((entries, None, true));
        }
        if next == cursor {
            // Provider repeated the cursor: the sequence is malformed, not
            // a clean end.
            return Ok((entries, None, false));
        }
        Ok((entries, Some(next), false))
    }

    pub fn list(&self, file_id: &str) -> Result<Vec<Entry>> {
        let parent = if file_id.trim().is_empty() {
            "/"
        } else {
            file_id.trim()
        };
        let mut all = Vec::new();
        let mut cursor = String::new();
        let mut pages = 0usize;
        loop {
            pages += 1;
            if pages > 10_000 {
                bail!("移动云盘目录分页过多，已中止");
            }
            let body = serde_json::json!({
                "imageThumbnailStyleList": ["Small", "Large"],
                "orderBy": "updated_at",
                "orderDirection": "DESC",
                "pageInfo": {"pageCursor": cursor, "pageSize": PAGE_SIZE},
                "parentFileId": parent,
            });
            let text = self.personal_post("/file/list", body)?;
            let doc: serde_json::Value =
                serde_json::from_str(&text).context("解析移动云盘文件列表失败")?;
            let data = doc.get("data");
            let items = data
                .and_then(|d| d.get("items"))
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let next = data
                .and_then(|d| d.get("nextPageCursor"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            {
                let mut names = self.names.lock().unwrap();
                let mut sizes = self.sizes.lock().unwrap();
                for item in &items {
                    let Some(fid) = item.get("fileId").and_then(|v| v.as_str()) else {
                        continue;
                    };
                    let name = item
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string();
                    if !name.is_empty() {
                        names.insert(fid.to_string(), name);
                    }
                    let size = item.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
                    sizes.insert(fid.to_string(), size);
                }
            }
            for item in items {
                let Some(fid) = item.get("fileId").and_then(|v| v.as_str()) else {
                    continue;
                };
                let name = item
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                let kind = item.get("type").and_then(|v| v.as_str()).unwrap_or("file");
                let is_dir = kind == "folder";
                let size = item.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
                let mtime = item
                    .get("updatedAt")
                    .and_then(|v| v.as_str())
                    .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                    .map(|dt| dt.timestamp())
                    .unwrap_or(0);
                all.push(Entry {
                    name,
                    path: fid.to_string(),
                    is_dir,
                    size,
                    mtime,
                });
            }
            if next.is_empty() || next == cursor {
                break;
            }
            cursor = next;
        }
        all.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| crate::util::natural_cmp(&a.name, &b.name))
        });
        Ok(all)
    }

    pub fn cached_dlink(&self, fid: &str) -> Option<DownloadInfo> {
        let epoch = self.auth_epoch.load(Ordering::SeqCst);
        self.dlinks.lock().unwrap().get(fid, epoch)
    }

    pub fn invalidate_dlink(&self, fid: &str) {
        self.dlinks.lock().unwrap().invalidate(fid);
    }

    pub fn downlink(&self, fid: &str) -> Result<DownloadInfo> {
        if let Some(info) = self.cached_dlink(fid) {
            return Ok(info);
        }
        let outcome = self.dlink_flight.run(fid.to_string(), || {
            if let Some(info) = self.cached_dlink(fid) {
                return Ok(info);
            }
            self.fetch_downlink(fid).map_err(|error| error.to_string())
        });
        match outcome.value {
            Ok(info) => Ok(info),
            Err(message) => anyhow::bail!("{message}"),
        }
    }

    fn fetch_downlink(&self, fid: &str) -> Result<DownloadInfo> {
        let text = self.personal_post(
            "/file/getDownloadUrl",
            serde_json::json!({"fileId": fid}),
        )?;
        let doc: serde_json::Value =
            serde_json::from_str(&text).context("解析移动云盘下载直链失败")?;
        let data = doc.get("data");
        let cdn_switch = data
            .and_then(|d| d.get("cdnSwitch"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let cdn_url = data
            .and_then(|d| d.get("cdnUrl"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        let url = if cdn_switch && !cdn_url.is_empty() {
            cdn_url
        } else {
            data.and_then(|d| d.get("url"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
        };
        if url.is_empty() {
            bail!("移动云盘下载接口未返回直链");
        }
        let info = DownloadInfo {
            url: url.to_string(),
            size: self.sizes.lock().unwrap().get(fid).copied(),
            name: self.names.lock().unwrap().get(fid).cloned(),
        };
        let epoch = self.auth_epoch.load(Ordering::SeqCst);
        self.dlinks.lock().unwrap().put(fid, info.clone(), epoch);
        Ok(info)
    }

    pub fn resolve_name(&self, fid: &str) -> Result<String> {
        if let Some(name) = self.names.lock().unwrap().get(fid).cloned() {
            return Ok(name);
        }
        let info = self.downlink(fid)?;
        info.name
            .filter(|name| !name.trim().is_empty())
            .ok_or_else(|| anyhow!("无法获取移动云盘文件名，请从书源浏览打开"))
    }

    pub fn probe(&self, url: &str) -> (bool, u64) {
        match self.probe_checked(url) {
            Ok(probe) => (probe.supported, probe.total_size.unwrap_or(0)),
            Err(_) => (false, 0),
        }
    }

    pub fn probe_checked(&self, url: &str) -> std::result::Result<RangeProbe, RemoteScanError> {
        let resp = self
            .client
            .get(url)
            .header(RANGE, "bytes=0-0")
            .header(ACCEPT_ENCODING, "identity")
            .send()
            .map_err(|_| RemoteScanError::TransientNetwork("range_probe_network".into()))?;
        let status = resp.status().as_u16();
        let content_range = resp
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok());
        let content_length = resp
            .headers()
            .get(reqwest::header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok());
        classify_range_probe_response(status, content_range, content_length)
    }

    pub fn read_range_url(&self, url: &str, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let end = offset + buf.len() as u64 - 1;
        let mut resp = self
            .client
            .get(url)
            .header(RANGE, format!("bytes={offset}-{end}"))
            .header(ACCEPT_ENCODING, "identity")
            .send()
            .map_err(|e| io::Error::new(io::ErrorKind::Other, format!("Range 请求失败:{e}")))?;
        if resp.status() == StatusCode::FORBIDDEN || resp.status() == StatusCode::UNAUTHORIZED {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "移动云盘直链失效，请重试",
            ));
        }
        if resp.status() != StatusCode::PARTIAL_CONTENT {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                format!("移动云盘直链未支持 Range(HTTP {})", resp.status().as_u16()),
            ));
        }
        let mut filled = 0usize;
        while filled < buf.len() {
            match resp.read(&mut buf[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) => return Err(e),
            }
        }
        Ok(filled)
    }

    pub fn download_to_raw_cache(
        &self,
        fid: &str,
        progress: Option<Arc<DownloadProgress>>,
    ) -> Result<PathBuf> {
        if let Some(path) = raw_cache_path(&self.origin(), fid) {
            if let Some(prog) = &progress {
                if let Ok(meta) = std::fs::metadata(&path) {
                    prog.downloaded.store(meta.len(), Ordering::SeqCst);
                    prog.total.store(meta.len(), Ordering::SeqCst);
                }
            }
            return Ok(path);
        }
        let info = self.downlink(fid)?;
        let name = info
            .name
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| "file.cbz".to_string());
        let name = name.rsplit(['/', '\\']).next().unwrap_or("file.cbz").to_string();
        let raw_dir = crate::cache::CacheDir::Raw
            .ensure()
            .context("创建 raw/ 缓存目录失败")?;
        let hash = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            format!("{}{}", self.origin(), fid).hash(&mut h);
            format!("{:016x}", h.finish())
        };
        let dir = raw_dir.join(&hash);
        std::fs::create_dir_all(&dir).ok();
        let file_path = dir.join(&name);
        if let Ok(meta) = std::fs::metadata(&file_path) {
            if meta.len() > 0 {
                return Ok(file_path);
            }
        }
        let mut resp = self
            .client
            .get(&info.url)
            .send()
            .map_err(|e| anyhow!("下载失败:{e}"))?;
        if resp.status() == StatusCode::FORBIDDEN {
            self.invalidate_dlink(fid);
            let info2 = self.downlink(fid)?;
            resp = self
                .client
                .get(&info2.url)
                .send()
                .map_err(|e| anyhow!("下载失败:{e}"))?;
        }
        if !resp.status().is_success() {
            bail!(
                "下载失败:HTTP {} {}",
                resp.status().as_u16(),
                resp.text().unwrap_or_default().chars().take(200).collect::<String>()
            );
        }
        let total = resp.content_length().unwrap_or(info.size.unwrap_or(0));
        if let Some(p) = &progress {
            p.total.store(total, Ordering::SeqCst);
        }
        let mut writer = crate::cache::AtomicCacheFile::create(&file_path)?;
        let mut buf = [0u8; 64 * 1024];
        let mut written: u64 = 0;
        loop {
            let n = resp.read(&mut buf).context("读取下载流失败")?;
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
}

pub struct Mobile139File {
    client: Arc<Mobile139Client>,
    fid: String,
    len: u64,
    dlink: Mutex<Option<String>>,
}

impl Mobile139File {
    pub fn new(client: Arc<Mobile139Client>, fid: String, len: u64, dlink: String) -> Self {
        Mobile139File {
            client,
            fid,
            len,
            dlink: Mutex::new(Some(dlink)),
        }
    }

    fn get_dlink(&self) -> io::Result<String> {
        if let Some(url) = self.dlink.lock().unwrap().clone() {
            return Ok(url);
        }
        let info = self
            .client
            .downlink(&self.fid)
            .map_err(|e| io::Error::new(io::ErrorKind::Other, format!("取直链失败:{e}")))?;
        *self.dlink.lock().unwrap() = Some(info.url.clone());
        Ok(info.url)
    }
}

impl ByteSource for Mobile139File {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let url = self.get_dlink()?;
        match self.client.read_range_url(&url, offset, buf) {
            Ok(n) => Ok(n),
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                self.client.invalidate_dlink(&self.fid);
                *self.dlink.lock().unwrap() = None;
                let url2 = self.get_dlink()?;
                self.client
                    .read_range_url(&url2, offset, buf)
                    .map_err(|_| e)
            }
            Err(e) => Err(e),
        }
    }
}

pub fn raw_cache_dir(origin: &str, fid: &str) -> PathBuf {
    use std::hash::{Hash, Hasher};
    let hash = {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        format!("{origin}{fid}").hash(&mut h);
        format!("{:016x}", h.finish())
    };
    crate::cache::CacheDir::Raw.path().join(&hash)
}

pub fn raw_cache_path(origin: &str, fid: &str) -> Option<PathBuf> {
    crate::cache::CacheDir::Raw.ensure().ok()?;
    let dir = raw_cache_dir(origin, fid);
    for entry in std::fs::read_dir(&dir).ok()?.flatten() {
        if let Ok(meta) = entry.metadata() {
            if meta.len() > 0 {
                return Some(entry.path());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_matches_openlist_cloud139_formula() {
        let body = r#"{"name":"带引号的\"文件\"","size":42}"#;
        assert_eq!(
            calc_sign(body, "2026-01-02 03:04:05", "abcdefghijklmnop"),
            "68BF4B8DA8C64F6104A2543829156162"
        );
    }

    #[test]
    fn qr_status_codes_follow_web_contract() {
        let (status, _msg, streak, clear) =
            qr_map_code("200059541", "未找到设备的二维码信息", 2);
        assert_eq!((status, streak, clear), (0, 0, false));
        assert_eq!(qr_map_code("200059548", "", 0).0, 1);
        assert_eq!(qr_map_code("200059542", "", 0).0, 3);
        assert_eq!(qr_map_code("200059549", "", 0).0, 4);
        for code in ["200059543", "200059545", "200059546", "200059547"] {
            assert_eq!(qr_map_code(code, "", 0).0, -1, "{code}");
        }
        assert_eq!(qr_map_code("9999", "登录失败", 0).0, 0);
        assert_eq!(qr_map_code("9999", "登录失败", 1).0, 0);
        let (status, _msg, _streak, clear) = qr_map_code("9999", "登录失败", 2);
        assert_eq!((status, clear), (-1, true));
    }

    #[test]
    fn parse_authorization_reads_account_and_expiry() {
        let auth = authorization_from_token("13800000000", "tok|r|s|1900000000000");
        let parsed = AuthState::parse(&format!("Basic {auth}")).unwrap();
        assert_eq!(parsed.account, "13800000000");
        assert_eq!(parsed.token_info, "tok|r|s|1900000000000");
        assert_eq!(parsed.expire_at_ms, 1_900_000_000_000);
    }

    #[test]
    fn decode_qr_login_success_aes_ecb_hex() {
        use aes::cipher::{BlockEncrypt, KeyInit};
        let plain =
            br#"{"account":"13900001111","authToken":"tok-xyz","userDomainId":"ud-9"}"#;
        let cipher = Aes128::new_from_slice(DATA_KEY.as_bytes()).unwrap();
        let mut data = plain.to_vec();
        let pad = 16 - (data.len() % 16);
        data.extend(std::iter::repeat(pad as u8).take(pad));
        for chunk in data.chunks_exact_mut(16) {
            let block = aes::cipher::generic_array::GenericArray::from_mut_slice(chunk);
            cipher.encrypt_block(block);
        }
        let hex_text = hex_lower(&data);
        let doc = serde_json::json!({"success": true, "data": hex_text});
        let login = decode_login_success(&doc).expect("login decoded");
        assert_eq!(login.account, "13900001111");
        assert_eq!(
            login.authorization,
            authorization_from_token("13900001111", "tok-xyz")
        );
        assert!(decode_login_success(&serde_json::json!({"success": true, "data": {"account": "1"}})).is_none());
    }

    #[test]
    #[ignore = "live network smoke: requires access to yun.139.com"]
    fn live_qr_start_returns_qrcode() {
        let info = qr_start().expect("qr_start");
        assert!(info.qrcode.starts_with("https://yun.139.com/w/#/qrcLogin?sID="));
        assert!(info.qrcode.contains("&dID="));
        assert!(info.qrcode.ends_with("&cType=9"));
        assert!(info.expires_at_ms > now_ms());
        qr_cancel(&info.token);
    }

    #[test]
    #[ignore = "live network smoke: requires access to yun.139.com"]
    fn live_qr_poll_waits_before_scan() {
        let info = qr_start().expect("qr_start");
        let poll = qr_poll(&info.token).expect("qr_poll");
        qr_cancel(&info.token);
        assert_eq!(poll.status, 0, "message={}", poll.message);
        assert!(!poll.message.is_empty());
    }

    #[test]
    fn qr_envelope_cbc_roundtrip() {
        let plain = br#"{"success":true,"data":{"ok":1}}"#;
        let enc = aes_cbc_encrypt_b64(plain, AUTH_KEY.as_bytes()).unwrap();
        let dec = aes_cbc_decrypt_b64(&enc, AUTH_KEY.as_bytes()).unwrap();
        assert_eq!(dec, plain);
    }
}
