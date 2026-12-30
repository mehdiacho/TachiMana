//! Encrypted NAS journal carrier (`relay-storage/1`, `docs/protocol/capabilities/relay-storage-1.md`).
//!
//! Allows linked peers to exchange `changes/1` journal entries asynchronously through shared NAS
//! storage (`LocalMount` or `WebDav`) without requiring both devices to be online simultaneously.

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::journal::{Entry, Journal, MAX_LIMIT};
use crate::roles::Mode;
use crate::{Result, SyncError};

/// Binary envelope magic bytes (`TMS1` = TachiMana Sync v1).
pub const MAGIC: &[u8; 4] = b"TMS1";
pub const NONCE_LEN: usize = 12;
const KEY_DOMAIN_PREFIX: &str = "tachimana-relay-storage-v1:";
const MAX_SEGMENT_BYTES: u64 = 32 * 1024 * 1024;

/// Plaintext JSON body sealed inside a `TMS1` relay segment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelaySegment {
    pub version: u32,
    pub profile_id: String,
    pub device_id: String,
    pub from_seq: i64,
    pub to_seq: i64,
    pub written_at: i64,
    pub entries: Vec<Entry>,
}

/// Summary of one `pull_from_peer` pass over the NAS relay.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RelayPullReport {
    pub segments_read: usize,
    pub entries_received: usize,
    pub applied: usize,
    pub new_cursor: i64,
}

/// Derives the 32-byte AES-256-GCM relay key from a shared `X-Link-Key`.
pub fn derive_key(link_key: &str) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(KEY_DOMAIN_PREFIX.as_bytes());
    h.update(link_key.as_bytes());
    h.finalize().into()
}

/// Builds the AAD binding a segment to its `(profile_id, device_id)` directory.
pub fn aad_for(profile_id: &str, device_id: &str) -> String {
    format!("{profile_id}/{device_id}")
}

/// Canonical zero-padded filename for a segment covering `[from_seq, to_seq]`.
pub fn segment_filename(from_seq: i64, to_seq: i64) -> String {
    format!("seg-{from_seq:012}-{to_seq:012}.enc")
}

/// Parses `seg-<from>-<to>.enc` into `(from_seq, to_seq)`.
pub fn parse_segment_filename(name: &str) -> Option<(i64, i64)> {
    let stem = name.strip_prefix("seg-")?.strip_suffix(".enc")?;
    let (a, b) = stem.split_once('-')?;
    let from = a.parse::<i64>().ok()?;
    let to = b.parse::<i64>().ok()?;
    (from >= 0 && to >= from).then_some((from, to))
}

/// Remote path segments for `.tachimana/sync/<profileId>/<deviceId>`.
pub fn peer_dir_segments(profile_id: &str, device_id: &str) -> Vec<String> {
    vec![
        ".tachimana".to_owned(),
        "sync".to_owned(),
        profile_id.to_owned(),
        device_id.to_owned(),
    ]
}

fn validate_relay_params(link_key: &str, profile_id: &str, device_id: &str) -> Result<()> {
    if link_key.is_empty() {
        return Err(SyncError::Protocol(
            "relay link_key must not be empty".into(),
        ));
    }
    if profile_id.is_empty() || profile_id.contains('/') || profile_id.contains('\\') {
        return Err(SyncError::Protocol("relay profile_id is invalid".into()));
    }
    if device_id.is_empty() || device_id.contains('/') || device_id.contains('\\') {
        return Err(SyncError::Protocol("relay device_id is invalid".into()));
    }
    Ok(())
}

/// Seals `plaintext` bytes using AES-256-GCM with an explicit 12-byte `nonce` (used by deterministic
/// golden vector tests and by [`seal_segment`]).
pub fn seal_bytes_with_nonce(
    link_key: &str,
    profile_id: &str,
    device_id: &str,
    nonce: &[u8; NONCE_LEN],
    plaintext: &[u8],
) -> Result<Vec<u8>> {
    validate_relay_params(link_key, profile_id, device_id)?;
    let key = derive_key(link_key);
    let cipher = Aes256Gcm::new_from_slice(&key)
        .map_err(|e| SyncError::Protocol(format!("relay cipher init failed: {e}")))?;
    let aad = aad_for(profile_id, device_id);
    let ct = cipher
        .encrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: plaintext,
                aad: aad.as_bytes(),
            },
        )
        .map_err(|e| SyncError::Protocol(format!("relay encrypt failed: {e}")))?;
    let mut out = Vec::with_capacity(MAGIC.len() + NONCE_LEN + ct.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(nonce);
    out.extend_from_slice(&ct);
    Ok(out)
}

/// Unseals a `TMS1` binary envelope and verifies the AAD matches `(profile_id, device_id)`.
pub fn unseal_bytes(
    link_key: &str,
    profile_id: &str,
    device_id: &str,
    envelope: &[u8],
) -> Result<Vec<u8>> {
    validate_relay_params(link_key, profile_id, device_id)?;
    let min_len = MAGIC.len() + NONCE_LEN + 16;
    if envelope.len() < min_len {
        return Err(SyncError::Protocol("relay segment is too short".into()));
    }
    if envelope.get(..4) != Some(MAGIC.as_slice()) {
        return Err(SyncError::Protocol(
            "relay segment missing TMS1 magic".into(),
        ));
    }
    let nonce_slice = envelope
        .get(4..16)
        .ok_or_else(|| SyncError::Protocol("relay segment missing nonce".into()))?;
    let ct = envelope
        .get(16..)
        .ok_or_else(|| SyncError::Protocol("relay segment missing ciphertext".into()))?;
    let key = derive_key(link_key);
    let cipher = Aes256Gcm::new_from_slice(&key)
        .map_err(|e| SyncError::Protocol(format!("relay cipher init failed: {e}")))?;
    let aad = aad_for(profile_id, device_id);
    cipher
        .decrypt(
            Nonce::from_slice(nonce_slice),
            Payload {
                msg: ct,
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| SyncError::Protocol("relay segment authentication failed".into()))
}

/// Seals a [`RelaySegment`] with a fresh random 96-bit nonce.
pub fn seal_segment(link_key: &str, segment: &RelaySegment) -> Result<Vec<u8>> {
    let mut nonce = [0u8; NONCE_LEN];
    getrandom::fill(&mut nonce)
        .map_err(|e| SyncError::Protocol(format!("relay nonce rng failed: {e}")))?;
    let plaintext = serde_json::to_vec(segment)
        .map_err(|e| SyncError::Protocol(format!("relay segment encode failed: {e}")))?;
    seal_bytes_with_nonce(
        link_key,
        &segment.profile_id,
        &segment.device_id,
        &nonce,
        &plaintext,
    )
}

/// Unseals and deserializes a [`RelaySegment`].
pub fn unseal_segment(
    link_key: &str,
    profile_id: &str,
    device_id: &str,
    envelope: &[u8],
) -> Result<RelaySegment> {
    let plain = unseal_bytes(link_key, profile_id, device_id, envelope)?;
    let seg: RelaySegment = serde_json::from_slice(&plain)
        .map_err(|e| SyncError::Protocol(format!("relay segment json invalid: {e}")))?;
    if seg.version != 1 {
        return Err(SyncError::Protocol(format!(
            "unsupported relay segment version {}",
            seg.version
        )));
    }
    if seg.profile_id != profile_id || seg.device_id != device_id {
        return Err(SyncError::Protocol(
            "relay segment identity does not match directory".into(),
        ));
    }
    Ok(seg)
}

/// Identity and shared link key for pushing or pulling encrypted relay segments.
#[derive(Debug, Clone, Copy)]
pub struct RelayPeer<'a> {
    pub profile_id: &'a str,
    pub device_id: &'a str,
    pub link_key: &'a str,
    pub role: Mode,
}

/// Pushes any local journal entries after `after_seq` to `.tachimana/sync/<profileId>/<myDeviceId>/`.
/// Respects `roles/1`: a `Mode::TheyLead` follower does not push.
/// Returns the new `last_pushed_seq` (unchanged if there was nothing new to push).
pub async fn push_pending(
    backend: &tm_remote::Backend,
    journal: &Journal,
    me: RelayPeer<'_>,
    after_seq: i64,
    written_at: i64,
) -> Result<i64> {
    if !me.role.sends_mine() {
        return Ok(after_seq);
    }
    let mut cursor = after_seq;
    loop {
        let page = journal
            .after(cursor, "", MAX_LIMIT)
            .map_err(|e| SyncError::Protocol(e.to_string()))?;
        if page.changes.is_empty() {
            break;
        }
        let from_seq = page
            .changes
            .first()
            .map(|e| e.seq)
            .unwrap_or(cursor.saturating_add(1));
        let to_seq = page.next;
        let segment = RelaySegment {
            version: 1,
            profile_id: me.profile_id.to_owned(),
            device_id: me.device_id.to_owned(),
            from_seq,
            to_seq,
            written_at,
            entries: page.changes,
        };
        let sealed = seal_segment(me.link_key, &segment)?;

        let mut path_segs = peer_dir_segments(me.profile_id, me.device_id);
        path_segs.push(segment_filename(from_seq, to_seq));

        let tmp_dir = tempfile::tempdir().map_err(SyncError::Io)?;
        let tmp_file = tmp_dir.path().join("segment.enc");
        tokio::fs::write(&tmp_file, &sealed)
            .await
            .map_err(SyncError::Io)?;

        backend
            .put_file(&path_segs, &tmp_file)
            .await
            .map_err(|e| SyncError::Http(e.to_string()))?;

        cursor = to_seq;
        if !page.more {
            break;
        }
    }

    Ok(cursor)
}

/// Pulls encrypted relay segments written by `peer.device_id` with `to_seq > cursor`, decrypts
/// them, and merges their entries into `journal` using `changes/1` rules.
/// Respects `roles/1`: if `peer.role == Mode::ILead`, peer entries are ignored.
pub async fn pull_from_peer(
    backend: &tm_remote::Backend,
    journal: &Journal,
    peer: RelayPeer<'_>,
    cursor: i64,
) -> Result<RelayPullReport> {
    let mut report = RelayPullReport {
        new_cursor: cursor,
        ..Default::default()
    };
    if !peer.role.takes_theirs() {
        return Ok(report);
    }
    let dir_segs = peer_dir_segments(peer.profile_id, peer.device_id);
    let listing = backend
        .list(&dir_segs)
        .await
        .map_err(|e| SyncError::Http(e.to_string()))?;

    let mut pending: Vec<(i64, i64, String)> = listing
        .into_iter()
        .filter(|e| !e.is_dir)
        .filter_map(|e| {
            let (from_seq, to_seq) = parse_segment_filename(&e.name)?;
            (to_seq > cursor).then_some((from_seq, to_seq, e.name))
        })
        .collect();
    pending.sort_by_key(|(from, to, _)| (*from, *to));

    let tmp_dir = tempfile::tempdir().map_err(SyncError::Io)?;
    for (from_seq, to_seq, name) in pending {
        let mut seg_path = dir_segs.clone();
        seg_path.push(name.clone());
        let local = tmp_dir.path().join(&name);
        backend
            .get_to(&seg_path, &local, MAX_SEGMENT_BYTES, |_, _| ())
            .await
            .map_err(|e| SyncError::Http(e.to_string()))?;
        let raw = tokio::fs::read(&local).await.map_err(SyncError::Io)?;
        let seg = unseal_segment(peer.link_key, peer.profile_id, peer.device_id, &raw)?;
        if seg.from_seq != from_seq || seg.to_seq != to_seq {
            return Err(SyncError::Protocol(format!(
                "relay segment sequence mismatch: filename {from_seq}..={to_seq} != payload {}..={}",
                seg.from_seq, seg.to_seq
            )));
        }

        report.segments_read = report.segments_read.saturating_add(1);
        report.entries_received = report.entries_received.saturating_add(seg.entries.len());

        for entry in seg.entries {
            let outcome = journal
                .receive(&entry)
                .map_err(|e| SyncError::Protocol(e.to_string()))?;
            if outcome.is_some() {
                report.applied = report.applied.saturating_add(1);
            }
        }
        report.new_cursor = report.new_cursor.max(seg.to_seq);
    }

    Ok(report)
}
