//! Separate authorisation for automatic deletion of remote index rows.
//!
//! The previous design let a completed scan (`Succeeded`) expose tombstones,
//! so a page-number or offset listing that ended normally (ENUMERATED) could
//! still hide/remove rows that had merely moved while the scan was running.
//! This module keeps deletion authorisation independent of scan completion:
//! scan state only says how far the walk got, never whether an item is gone.

use rusqlite::{params, Connection, OptionalExtension};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[flutter_rust_bridge::frb(ignore)]
pub enum DeletionEvidence {
    /// Nothing authorises a delete.
    None,
    /// Provider offered a consistent snapshot for the whole listing.
    VerifiedSnapshot,
    /// A per-item authoritative point check (404 with an authoritative
    /// semantics) proved the item is gone.
    AuthoritativePointCheck,
    /// Provider offered a reliable change log / tombstone feed.
    VerifiedChangeLog,
}

/// Whether the given completed generation may expose tombstones (hide rows,
/// clean caches) for `source_id`.  A source may only qualify when the user
/// has granted its type deletion authorisation through a recorded
/// capability; no provider does today, so this returns false for all.
pub fn auto_deletion_authorised(conn: &Connection, source_id: &str, generation: i64) -> bool {
    // Closed by default for every provider and every scan conclusion
    // (Succeeded / ENUMERATED alike).  The only open path is an explicitly
    // recorded evidence row for a test source under cfg(test).
    let recorded: Option<String> = conn
        .query_row(
            "SELECT evidence_kind FROM remote_deletion_evidence
             WHERE source_id=?1 AND generation=?2",
            params![source_id, generation],
            |row| row.get(0),
        )
        .optional()
        .ok()
        .flatten();
    #[cfg(test)]
    {
        let _ = source_id;
        if recorded.as_deref() == Some("verified_snapshot") {
            return true;
        }
    }
    let _ = recorded;
    false
}

/// Evidence kinds currently provided by the adapters (empty: none).
pub fn evidence_for_source(_source_type: &str) -> DeletionEvidence {
    DeletionEvidence::None
}

/// Test-only hook: grant deletion evidence for one source generation so
/// tests that exercise the downstream cleanup paths can do so explicitly.
/// Never called from production code.
#[doc(hidden)]
pub fn grant_test_evidence(conn: &Connection, source_id: &str, generation: i64) -> bool {
    record_deletion_evidence(conn, source_id, generation, DeletionEvidence::VerifiedSnapshot)
        .is_ok()
}

pub fn record_deletion_evidence(
    conn: &Connection,
    source_id: &str,
    generation: i64,
    evidence: DeletionEvidence,
) -> rusqlite::Result<()> {
    let kind = match evidence {
        DeletionEvidence::None => return Ok(()),
        DeletionEvidence::VerifiedSnapshot => "verified_snapshot",
        DeletionEvidence::AuthoritativePointCheck => "authoritative_point_check",
        DeletionEvidence::VerifiedChangeLog => "verified_change_log",
    };
    conn.execute(
        "INSERT INTO remote_deletion_evidence(source_id,generation,evidence_kind,recorded_at)
         VALUES(?1,?2,?3,?4)
         ON CONFLICT(source_id,generation) DO UPDATE SET evidence_kind=excluded.evidence_kind",
        params![source_id, generation, kind, crate::db::now_ms()],
    )?;
    Ok(())
}
