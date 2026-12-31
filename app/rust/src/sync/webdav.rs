//! WebDAV Sync State 传输（ADR-024 §2/§17）。
//!
//! 复用 `source::webdav::WebDavClient`（书源与同步共用同一会话模型）。
//! 以首次读取的强 ETag 提交，初始化及实体文件仅允许创建。

use std::collections::HashMap;

use anyhow::{bail, Context, Result};

use crate::source::webdav::WebDavClient;
use crate::sync::actor::DeviceFile;
use crate::sync::state::{self, verify_manifest, Manifest};

fn is_not_found_err(e: &anyhow::Error) -> bool {
    let s = format!("{e:#}");
    s.contains("404") || s.contains("文件不存在") || s.contains("路径不存在")
}

fn join(dir: &str, name: &str) -> String {
    let d = dir.trim_matches('/');
    if d.is_empty() {
        name.to_string()
    } else {
        format!("{d}/{name}")
    }
}

/// 确保远端同步目录结构存在（base / state / devices；MKCOL 幂等）。
/// 坚果云等服务器在父目录不存在时 PUT 返回 409，必须先建目录。
fn ensure_dirs(client: &WebDavClient, dir: &str) -> Result<()> {
    client.make_dir(dir)?;
    client.make_dir(&join(dir, state::STATE_DIR))?;
    client.make_dir(&join(dir, state::DEVICES_DIR))?;
    Ok(())
}

/// 读取远端 manifest；未初始化（404）返回 None。
pub fn read_manifest(client: &WebDavClient, dir: &str) -> Result<Option<Manifest>> {
    let path = join(dir, state::MANIFEST_FILE);
    match client.download_file(&path) {
        Ok(bytes) => {
            let m: Manifest = serde_json::from_slice(&bytes).context("解析远端 manifest 失败")?;
            verify_manifest(&m)?;
            Ok(Some(m))
        }
        Err(e) if is_not_found_err(&e) => Ok(None),
        Err(e) => Err(e),
    }
}

type Remote = (Manifest, HashMap<String, Vec<u8>>);
pub(super) fn download_state(
    client: &WebDavClient,
    dir: &str,
) -> Result<(Option<Remote>, Option<String>)> {
    let current = client.versioned_get(&join(dir, state::MANIFEST_FILE))?;
    probe(client, dir)?;
    let Some((bytes, tag)) = current else {
        return Ok((None, None));
    };
    let manifest: Manifest = serde_json::from_slice(&bytes)?;
    verify_manifest(&manifest)?;
    let mut files = HashMap::new();
    for (entity, name) in &manifest.files {
        let data = client
            .download_file(&join(dir, name))
            .with_context(|| format!("下载远端状态文件 {name} 失败"))?;
        // ADR-028：新协议下被引用的状态文件绝不可能是空的（实体清空 = 墓碑条目）。
        // 空文件只可能来自旧版 bug（把未变化实体写成 0 字节）——直接报错阻止
        // "远端为空 → 全量墓碑"灾难，提示用户保护原始数据，而不是静默清库。
        if data.is_empty() {
            bail!(
                "远端状态文件 {name} 为空（疑似旧版残留或损坏）；已停止同步，请备份各端与远端历史后核对"
            );
        }
        files.insert(entity.clone(), data);
    }
    Ok((Some((manifest, files)), Some(tag)))
}
/// 用独立随机资源验证服务确实拒绝重复创建和过期覆盖。
fn probe(client: &WebDavClient, dir: &str) -> Result<()> {
    ensure_dirs(client, dir)?;
    let path = join(
        dir,
        &format!("rch-probe-{:032x}.json", rand::random::<u128>()),
    );
    if !client.conditional_put(&path, b"0", None)? {
        bail!("无法创建条件写探针")
    }
    let result = (|| -> Result<()> {
        if client.conditional_put(&path, b"1", None)? {
            bail!("服务忽略 If-None-Match，已停写")
        }
        let (body, tag) = client.versioned_get(&path)?.context("探针不可读")?;
        if body != b"0"
            || !client.conditional_put(&path, b"1", Some(&tag))?
            || client.conditional_put(&path, b"2", Some(&tag))?
        {
            bail!("服务未通过 If-Match 验证，已停写")
        }
        let (body, next) = client.versioned_get(&path)?.context("探针不可读")?;
        if body != b"1" || next == tag {
            bail!("条件写回读异常，已停写")
        }
        Ok(())
    })();
    let cleanup = client.delete_file(&path);
    result?;
    cleanup
}
pub(super) fn upload_state(
    client: &WebDavClient,
    dir: &str,
    manifest: &Manifest,
    files: &HashMap<String, Vec<u8>>,
    etag: Option<&str>,
) -> Result<()> {
    for (entity, data) in files {
        let name = manifest.files.get(entity).context("缺少实体引用")?;
        if data.is_empty() || !client.conditional_put(&join(dir, name), data, None)? {
            bail!("实体为空或文件名冲突，已停写")
        }
    }
    if !client.conditional_put(
        &join(dir, state::MANIFEST_FILE),
        &serde_json::to_vec(manifest)?,
        etag,
    )? {
        bail!("远端状态已变化（revision 冲突），请重新合并后重试")
    }
    Ok(())
}

/// 读取远端 devices 目录（不存在 → 空）。
pub fn read_devices(client: &WebDavClient, dir: &str) -> Result<Vec<DeviceFile>> {
    let devices_dir = join(dir, state::DEVICES_DIR);
    let entries = match client.list(&devices_dir) {
        Ok(e) => e,
        Err(e) if is_not_found_err(&e) => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut out = Vec::new();
    for e in entries {
        if e.is_dir || !e.name.ends_with(".json") {
            continue;
        }
        if let Ok(bytes) = client.download_file(&e.path) {
            if let Ok(f) = serde_json::from_slice::<DeviceFile>(&bytes) {
                out.push(f);
            }
        }
    }
    Ok(out)
}

/// 上传本机设备文件（每台设备只写自己的文件，直接 PUT 覆盖安全）。
pub fn upload_device_file(client: &WebDavClient, dir: &str, device: &DeviceFile) -> Result<()> {
    ensure_dirs(client, dir)?;
    let devices_dir = join(dir, state::DEVICES_DIR);
    let path = join(&devices_dir, &format!("{}.json", device.device_id));
    let bytes = serde_json::to_vec(device)?;
    client.upload_file(&path, &bytes)?;
    Ok(())
}

#[cfg(test)]
#[path = "conditional_tests.rs"]
mod conditional_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_normalizes_dir_slashes() {
        assert_eq!(join("RCH/sync", "manifest.json"), "RCH/sync/manifest.json");
        assert_eq!(
            join("/RCH/sync/", "state/x.jsonl"),
            "RCH/sync/state/x.jsonl"
        );
        assert_eq!(join("", "manifest.json"), "manifest.json");
    }

    #[test]
    fn not_found_detection() {
        let e = anyhow::anyhow!("下载失败:HTTP 404 文件不存在（可能尚未推送）");
        assert!(is_not_found_err(&e));
        let e2 = anyhow::anyhow!("下载失败:HTTP 500 服务器错误");
        assert!(!is_not_found_err(&e2));
    }
}
