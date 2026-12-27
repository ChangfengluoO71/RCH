use super::model::RemoteEntry;
use std::fmt;
#[flutter_rust_bridge::frb(ignore)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteScanError {
    NotFound,
    Forbidden,
    RateLimited {
        retry_after_ms: Option<u64>,
    },
    TransientNetwork(String),
    MalformedResponse(String),
    RangeUnavailable,
    Cancelled,
    Unauthorized,
    /// The provider refused access for this specific directory (403 on one
    /// folder) while the account/session itself is still valid: this is a
    /// permanent failure of that directory only, never of the account.
    DirectoryForbidden,
    Unsupported,
    Io(String),
    Provider(String),
    /// An HTTP response that carries useful protocol information but does not
    /// map to one of the provider-independent categories above.  Keeping the
    /// stage and status lets the UI distinguish WAF/endpoint failures from a
    /// genuine lack of Range support without persisting response bodies.
    HttpStatus {
        stage: String,
        status: u16,
    },
}
impl fmt::Display for RemoteScanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for RemoteScanError {}
#[flutter_rust_bridge::frb(ignore)]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteCapabilities {
    pub range_read: bool,
    pub pagination: bool,
}

/// How trustworthy a provider's listing *tail* is.
///
/// `Unverified` is the conservative default: a directory that ends because a
/// page was short, a `total` count was reached or a cursor was missing may
/// still be incomplete (concurrent moves, throttling, legacy truncation).
/// Only a provider whose code path proves exhaustion (for example S3
/// `IsTruncated=false`, FTP `226` transfer complete) may report
/// `Authoritative`.  The scanner uses this to decide whether "every page
/// arrived" may be presented as a completed enumeration; it never authorizes
/// automatic deletion.
#[flutter_rust_bridge::frb(ignore)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ScanListingGuarantee {
    #[default]
    Unverified,
    Authoritative,
}

/// Result of a bounded `bytes=0-0` probe.  A successful probe is only one
/// that returned `206 Partial Content` with a valid `Content-Range` header.
/// Providers that answer with a full `200` response are reported as
/// unsupported, not as a transport error.
#[flutter_rust_bridge::frb(ignore)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RangeProbe {
    pub supported: bool,
    pub total_size: Option<u64>,
}

/// Classify a provider's Range probe response without exposing body contents.
/// This pure boundary is shared by provider adapters and deliberately keeps
/// HTTP status information for authentication/WAF/transient failures.
pub fn classify_range_probe_response(
    status: u16,
    content_range: Option<&str>,
    content_length: Option<u64>,
) -> Result<RangeProbe, RemoteScanError> {
    match status {
        401 => return Err(RemoteScanError::Unauthorized),
        403 => return Err(RemoteScanError::Forbidden),
        404 => return Err(RemoteScanError::NotFound),
        405 => {
            return Err(RemoteScanError::HttpStatus {
                stage: "range_probe".into(),
                status,
            })
        }
        408 | 425 | 429 | 500..=599 => {
            return Err(if status == 429 {
                RemoteScanError::RateLimited {
                    retry_after_ms: None,
                }
            } else {
                RemoteScanError::TransientNetwork(format!("range_probe_http_{status}"))
            })
        }
        _ => {}
    }

    if status == 206 {
        let Some(header) = content_range else {
            return Err(RemoteScanError::MalformedResponse(
                "range_probe_content_range".into(),
            ));
        };
        let Some((unit, value)) = header.split_once(' ') else {
            return Err(RemoteScanError::MalformedResponse(
                "range_probe_content_range".into(),
            ));
        };
        if !unit.eq_ignore_ascii_case("bytes") {
            return Err(RemoteScanError::MalformedResponse(
                "range_probe_content_range".into(),
            ));
        }
        let Some((range, total)) = value.split_once('/') else {
            return Err(RemoteScanError::MalformedResponse(
                "range_probe_content_range".into(),
            ));
        };
        let Some((start, end)) = range.split_once('-') else {
            return Err(RemoteScanError::MalformedResponse(
                "range_probe_content_range".into(),
            ));
        };
        let (start, end) = (start.trim().parse::<u64>(), end.trim().parse::<u64>());
        let (Ok(start), Ok(end)) = (start, end) else {
            return Err(RemoteScanError::MalformedResponse(
                "range_probe_content_range".into(),
            ));
        };
        let Ok(total) = total.trim().parse::<u64>() else {
            return Err(RemoteScanError::MalformedResponse(
                "range_probe_content_range".into(),
            ));
        };
        if start != 0 || end != 0 || total == 0 {
            return Err(RemoteScanError::MalformedResponse(
                "range_probe_content_range".into(),
            ));
        }
        return Ok(RangeProbe {
            supported: true,
            total_size: Some(total),
        });
    }

    // A server may ignore Range and return the complete representation.  It
    // is a valid response, but it cannot be used for bounded reads.
    Ok(RangeProbe {
        supported: false,
        total_size: content_length.filter(|size| *size > 0),
    })
}
#[flutter_rust_bridge::frb(ignore)]
pub trait RemoteProviderAdapter: Send + Sync {
    fn list(
        &self,
        path: &str,
        cursor: Option<&str>,
    ) -> Result<(Vec<RemoteEntry>, Option<String>), RemoteScanError>;
    /// Optional true pagination: fetch a single page for `path`.  Providers
    /// that only know how to aggregate a whole directory keep the default,
    /// which reports `Unsupported` so the caller falls back to `list` and the
    /// honest `Unverified` guarantee.  A returned `next` cursor is opaque to
    /// the caller; adapters must reject malformed or cyclic cursors with
    /// `MalformedResponse` instead of silently ending the listing.
    fn list_page(
        &self,
        _path: &str,
        _cursor: Option<&str>,
    ) -> Result<(Vec<RemoteEntry>, Option<String>), RemoteScanError> {
        Err(RemoteScanError::Unsupported)
    }
    /// Whether this adapter implements `list_page` (true) or only the legacy
    /// aggregated `list` (false).  Adapters that override `list_page` should
    /// also return true here; the engine then uses `list_page` exclusively
    /// and never falls back to a whole-directory aggregation.
    fn supports_list_pages(&self) -> bool {
        false
    }
    /// Whether this adapter's `list_page` (or `list`) end-of-directory is
    /// authoritative.  Default conservative.
    fn listing_guarantee(&self, _path: &str) -> ScanListingGuarantee {
        ScanListingGuarantee::Unverified
    }
    fn read_range(&self, path: &str, offset: u64, length: u64) -> Result<Vec<u8>, RemoteScanError>;
    fn read_file_limited(&self, path: &str, max_bytes: u64) -> Result<Vec<u8>, RemoteScanError>;
    /// 远端文件大小（可选）。扫描索引缺 size 时，封面 worker 用它补齐，
    /// 避免把封面永久判成 `cover_size_missing`。
    fn file_size(&self, _path: &str) -> Result<Option<u64>, RemoteScanError> {
        Ok(None)
    }
    fn normalize_path(&self, path: &str) -> String;
    /// Register a logical-to-provider path mapping supplied by a caller that
    /// already fetched a directory listing. Providers with opaque ids (for
    /// example fid/pickcode based sources) override this so a seeded root
    /// listing can still be followed recursively without listing the root a
    /// second time.
    fn register_path(&self, _logical_path: &str, _provider_path: &str) {}
    /// Return a provider-facing cache alias for a logical path when the
    /// provider uses opaque identifiers.  The scanner always writes the
    /// canonical logical key as well; this optional alias lets existing UI
    /// calls (which still pass the provider id) hit the scanner-produced
    /// cover without triggering another network request.
    fn cache_path(&self, logical_path: &str) -> Option<String> {
        Some(self.normalize_path(logical_path))
    }
    fn capabilities(
        &self,
        path: &str,
        fingerprint: &str,
    ) -> Result<RemoteCapabilities, RemoteScanError>;
}
