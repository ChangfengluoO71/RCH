//! 单实体历史预览。history 仅记录被替换的文件，不能据此还原整库 revision。

use std::collections::{BTreeSet, HashMap};

use anyhow::{ensure, Context, Result};
use rusqlite::Connection;

use super::{merge::SyncEntry, parse_remote_entity, snapshot, state, webdav};
use crate::source::webdav::WebDavClient;

type Rows = HashMap<String, SyncEntry>;

/// 不返回原始载荷，避免将来源配置等敏感字段带入诊断输出。
#[derive(Debug, PartialEq, Eq)]
pub enum RowState {
    Missing,
    Live { updated_at: i64, data_hash: String },
    Tombstone { updated_at: i64, data_hash: String },
}

#[derive(Debug)]
pub struct RowDiff {
    pub key: String,
    pub local: RowState,
    pub remote: RowState,
    pub base: RowState,
    pub history: RowState,
}

#[derive(Debug)]
pub struct HistoryPreview {
    pub library_id: String,
    pub manifest_revision: i64,
    pub current_file: Option<String>,
    pub history_file: String,
    pub differences: Vec<RowDiff>,
}

fn describe(entry: Option<&SyncEntry>) -> Result<RowState> {
    let Some(entry) = entry else {
        return Ok(RowState::Missing);
    };
    let updated_at = entry.updated_at;
    let data_hash = state::entity_hash(&serde_json::to_vec(&entry.data)?);
    Ok(if entry.deleted {
        RowState::Tombstone {
            updated_at,
            data_hash,
        }
    } else {
        RowState::Live {
            updated_at,
            data_hash,
        }
    })
}

fn differences(local: &Rows, remote: &Rows, base: &Rows, history: &Rows) -> Result<Vec<RowDiff>> {
    let keys: BTreeSet<_> = [local, remote, base, history]
        .into_iter()
        .flat_map(|rows| rows.keys())
        .collect();
    let mut out = Vec::new();
    for key in keys {
        let [l, r, b, h] = [local, remote, base, history].map(|rows| rows.get(key));
        if l == r && r == b && b == h {
            continue;
        }
        out.push(RowDiff {
            key: key.clone(),
            local: describe(l)?,
            remote: describe(r)?,
            base: describe(b)?,
            history: describe(h)?,
        });
    }
    Ok(out)
}

fn file_revision(name: &str, entity: &str) -> Option<i64> {
    let stem = name
        .strip_prefix(&format!("{}/{entity}-", state::STATE_DIR))?
        .strip_suffix(".jsonl")?;
    let rev = if let Some((rev, id)) = stem.split_once('-') {
        if id.len() != 32
            || !id
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        {
            return None;
        }
        rev
    } else {
        stem
    };
    let number = rev.parse::<i64>().ok()?;
    (number > 0 && number.to_string() == rev).then_some(number)
}
fn historical_name(manifest: &state::Manifest, entity: &str, revision: i64) -> Result<String> {
    let mut found = manifest
        .history
        .iter()
        .filter(|name| file_revision(name, entity) == Some(revision));
    let name = found.next().context("未找到历史文件")?;
    ensure!(found.next().is_none(), "历史版本引用不唯一");
    Ok(name.clone())
}

fn read_versions(
    manifest: &state::Manifest,
    entity: &str,
    revision: i64,
    mut get: impl FnMut(&str) -> Result<Vec<u8>>,
) -> Result<(Rows, Rows)> {
    ensure!(snapshot::ENTITIES.contains(&entity), "未知同步实体");
    ensure!(revision > 0 && revision < manifest.revision, "历史版本非法");
    let old = historical_name(&manifest, entity, revision)?;
    ensure!(
        manifest.history.contains(&old) && !manifest.files.values().any(|f| f == &old),
        "所选文件不属于已替换的历史版本"
    );
    let current = manifest.files.get(entity);
    if let Some(name) = current {
        let number = file_revision(name, entity).context("当前状态文件名非法")?;
        ensure!(
            number > revision && number <= manifest.revision,
            "当前状态文件引用非法"
        );
    }
    let history = parse_remote_entity(&get(&old)?)?;
    let remote = match current {
        Some(name) => parse_remote_entity(&get(name)?)?,
        None => Rows::new(),
    };
    Ok((remote, history))
}

pub(crate) fn check_library(conn: &Connection, manifest: &state::Manifest) -> Result<()> {
    use rusqlite::OptionalExtension;
    let bound: Option<String> = conn
        .query_row(
            "SELECT value FROM sync_meta WHERE key = ?1",
            [super::base::META_LIBRARY_ID],
            |r| r.get(0),
        )
        .optional()?;
    ensure!(
        !manifest.library_id.trim().is_empty()
            && bound.as_ref().is_none_or(|id| id == &manifest.library_id),
        "远端清单与本地同步库身份不匹配"
    );

    Ok(())
}
pub(crate) fn choices(manifest: &state::Manifest) -> Vec<serde_json::Value> {
    let mut versions = std::collections::BTreeMap::new();
    let current: BTreeSet<_> = manifest.files.values().collect();
    for name in &manifest.history {
        for entity in snapshot::ENTITIES {
            if let Some(revision) = file_revision(name, entity) {
                let valid = revision < manifest.revision
                    && !current.contains(name)
                    && manifest.files.get(entity).is_none_or(|f| {
                        file_revision(f, entity)
                            .is_some_and(|v| v > revision && v <= manifest.revision)
                    });
                versions
                    .entry((revision, entity))
                    .and_modify(|unique| *unique = false)
                    .or_insert(valid);
                break;
            }
        }
    }
    versions.into_iter().rev().filter(|(_,valid)|*valid).map(|((revision,entity),_)| {
serde_json::json!({"entity":entity,"revision":revision.to_string()})
}).collect()
}
/// dir 来自已配置的同步目录。仅 GET 清单及所选实体文件，不推进 base 或执行恢复。
pub fn preview_history(
    client: &WebDavClient,
    dir: &str,
    conn: &Connection,
    entity: &str,
    revision: i64,
) -> Result<HistoryPreview> {
    let manifest = webdav::read_manifest(client, dir)?.context("远端同步清单不存在")?;

    check_library(conn, &manifest)?;
    let versions = fetch_versions(client, dir, &manifest, entity, revision)?;
    compare_versions(conn, &manifest, entity, revision, versions)
}
pub(crate) fn fetch_versions(
    client: &WebDavClient,
    dir: &str,
    manifest: &state::Manifest,
    entity: &str,
    revision: i64,
) -> Result<(Rows, Rows)> {
    let (remote, history) = read_versions(manifest, entity, revision, |name| {
        let dir = dir.trim_matches('/');
        if dir.is_empty() {
            client.download_file(name)
        } else {
            client.download_file(&format!("{dir}/{name}"))
        }
    })?;

    Ok((remote, history))
}
pub(crate) fn compare_versions(
    conn: &Connection,
    manifest: &state::Manifest,
    entity: &str,
    revision: i64,
    (remote, history): (Rows, Rows),
) -> Result<HistoryPreview> {
    check_library(conn, manifest)?;
    let base = snapshot::load_base_snapshots(conn)?;
    let mut local = snapshot::load_local_snapshots(conn)?;
    snapshot::overlay_explicit_deletions(conn, &base, &mut local)?;
    let empty = Rows::new();
    Ok(HistoryPreview {
        library_id: manifest.library_id.clone(),
        manifest_revision: manifest.revision,
        current_file: manifest.files.get(entity).cloned(),
        history_file: historical_name(manifest, entity, revision)?,
        differences: differences(
            local.get(entity).unwrap_or(&empty),
            &remote,
            base.get(entity).unwrap_or(&empty),
            &history,
        )?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_filter_ambiguous_invalid_and_current_files() {
        let mut m = state::Manifest::new("lib", 6);
        m.files.insert("tags".into(), "state/tags-5.jsonl".into());
        for name in [
            "tags-1", "tags-3", "tags-3", "tags-5", "tags-9", "tags-04", "bad-1", "tags-2",
        ] {
            m.history.push(format!("state/{name}.jsonl"));
        }
        assert_eq!(
            serde_json::json!(choices(&m)),
            serde_json::json!([
                {"entity":"tags","revision":"2"}, {"entity":"tags","revision":"1"}
            ])
        );
    }
    use serde_json::json;

    #[test]
    fn unique_attempt_paths_are_unambiguous() {
        let mut m = state::Manifest::new("lib", 3);
        let name = format!("state/tags-1-{:032x}.jsonl", 5);
        m.history.push(name.clone());
        assert_eq!(historical_name(&m, "tags", 1).unwrap(), name);
        m.history.push("state/tags-1.jsonl".into());
        assert!(historical_name(&m, "tags", 1).is_err());
    }
    #[test]
    fn invalid_references_never_reach_download() {
        let mut m = state::Manifest::new("lib", 5);
        for name in [
            "../state/tags-1.jsonl",
            "state/tags-01.jsonl",
            "state/tags-1.jsonl?x",
            "state/%2e%2e/tags-1.jsonl",
            "state/metas-1.jsonl",
        ] {
            m.history = vec![name.into()];
            assert!(read_versions(&m, "tags", 1, |_| panic!()).is_err());
            m.history = vec!["state/tags-1.jsonl".into()];
            m.files.insert("tags".into(), name.into());
            assert!(read_versions(&m, "tags", 1, |_| panic!()).is_err());
        }
    }

    #[test]
    fn compares_carried_forward_remote_and_history_without_inferring_deletion() {
        let mut m = state::Manifest::new("lib", 5);
        m.history.push("state/tags-1.jsonl".into());
        m.files.insert("tags".into(), "state/tags-3.jsonl".into());
        let live = SyncEntry::live("a", 1, json!(1));
        let deleted = SyncEntry::tombstone("a", 3, json!(1));
        let (remote, history) = read_versions(&m, "tags", 1, |name| {
            Ok(serde_json::to_vec(match name {
                "state/tags-1.jsonl" => &live,
                "state/tags-3.jsonl" => &deleted,
                _ => panic!(),
            })?)
        })
        .unwrap();
        let rows = differences(&Rows::new(), &remote, &history, &history).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].local, RowState::Missing);
        assert!(matches!(rows[0].remote, RowState::Tombstone { .. }));
        assert!(matches!(rows[0].history, RowState::Live { .. }));
        assert_eq!(rows[0].base, rows[0].history);
        assert!(read_versions(&m, "tags", 1, |_| Ok(Vec::new())).is_err());
    }
}
