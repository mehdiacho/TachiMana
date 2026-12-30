//! Pluggable storage backends (`LocalMount` for mounted SMB folders, `WebDav`, and `DualBackend`
//! for automatic LAN ↔ Remote/Tailscale failover with a 500–800 ms LAN probe timeout).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

use crate::webdav::{RangeResponse, RemoteEntry, WebDav};
use crate::{Error, Result};

/// Default probe timeout for LAN reachability before switching to Remote/Tailscale (500–800 ms).
pub const DEFAULT_LAN_PROBE_TIMEOUT: Duration = Duration::from_millis(700);

/// Active transport mode reported to the UI and prefetcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EndpointMode {
    /// Connected to the primary LAN storage (`LocalMount` or LAN `WebDav`).
    Lan,
    /// Connected to the remote/Tailscale fallback endpoint.
    Remote,
    /// Neither endpoint is currently reachable.
    Offline,
}

impl EndpointMode {
    /// Sliding-window prefetch depth for this endpoint mode (blueprint §3.3).
    pub fn prefetch_ahead(self) -> usize {
        match self {
            Self::Lan => 10,
            Self::Remote => 2,
            Self::Offline => 0,
        }
    }

    /// How many chapters behind the current chapter to keep warm.
    pub fn keep_behind(self) -> usize {
        match self {
            Self::Lan => 2,
            Self::Remote => 1,
            Self::Offline => 0,
        }
    }
}

/// Native OS filesystem backend for a mounted SMB/NAS folder (e.g. `V:\Preview` on Windows).
/// Uses the exact same Mihon `<source>/<manga>/<chapter>.cbz` segment layout as WebDAV.
#[derive(Debug, Clone)]
pub struct LocalMount {
    root: PathBuf,
}

impl LocalMount {
    pub fn new(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        if root.as_os_str().is_empty() {
            return Err(Error::Config("Local mount path cannot be empty".into()));
        }
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Resolve `segments` safely under `self.root`, rejecting traversal, drive prefixes, or path separators.
    pub fn path_for(&self, segments: &[String]) -> Result<PathBuf> {
        let mut p = self.root.clone();
        for s in segments.iter().filter(|s| !s.trim().is_empty()) {
            if s == "."
                || s == ".."
                || s.contains('/')
                || s.contains('\\')
                || s.contains('\0')
                || s.contains(':')
            {
                return Err(Error::Config(format!("Bad path segment {s:?}")));
            }
            let mut comps = Path::new(s).components();
            match (comps.next(), comps.next()) {
                (Some(std::path::Component::Normal(_)), None) => {}
                _ => return Err(Error::Config(format!("Bad path segment {s:?}"))),
            }
            p.push(s);
        }
        Ok(p)
    }

    pub async fn test_connection(&self) -> Result<()> {
        let root = self.root.clone();
        let meta = tokio::fs::metadata(&root)
            .await
            .map_err(|e| Error::Io(root.display().to_string(), e))?;
        if !meta.is_dir() {
            return Err(Error::Config(format!(
                "{} is not a directory",
                root.display()
            )));
        }
        Ok(())
    }

    pub async fn probe(&self, timeout: Duration) -> bool {
        let root = self.root.clone();
        tokio::time::timeout(timeout, tokio::fs::metadata(root))
            .await
            .is_ok_and(|res| res.is_ok_and(|m| m.is_dir()))
    }

    pub async fn size_of(&self, segments: &[String]) -> Result<Option<Option<u64>>> {
        let p = self.path_for(segments)?;
        match tokio::fs::metadata(&p).await {
            Ok(m) if m.is_file() => Ok(Some(Some(m.len()))),
            Ok(_) => Ok(None),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(Error::Io(p.display().to_string(), e)),
        }
    }

    pub async fn list(&self, segments: &[String]) -> Result<Vec<RemoteEntry>> {
        let p = self.path_for(segments)?;
        let mut rd = match tokio::fs::read_dir(&p).await {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(Error::Io(p.display().to_string(), e)),
        };
        let mut out = Vec::new();
        while let Some(entry) = rd
            .next_entry()
            .await
            .map_err(|e| Error::Io(p.display().to_string(), e))?
        {
            let name = entry.file_name().to_string_lossy().into_owned();
            let meta = match entry.metadata().await {
                Ok(m) => m,
                Err(_) => continue,
            };
            out.push(RemoteEntry {
                name,
                is_dir: meta.is_dir(),
                size: if meta.is_dir() { 0 } else { meta.len() },
            });
        }
        Ok(out)
    }

    pub async fn create_collections(&self, segments: &[String]) -> Result<()> {
        let p = self.path_for(segments)?;
        tokio::fs::create_dir_all(&p)
            .await
            .map_err(|e| Error::Io(p.display().to_string(), e))
    }

    pub async fn put_file(&self, segments: &[String], file: &Path) -> Result<()> {
        let dest = self.path_for(segments)?;
        if let Some(parent) = dest.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| Error::Io(parent.display().to_string(), e))?;
        }
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let part_name = format!(
            ".{}.{}.part",
            dest.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("upload"),
            nonce
        );
        let part = dest.with_file_name(part_name);
        struct PartGuard(PathBuf);
        impl Drop for PartGuard {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let _guard = PartGuard(part.clone());
        tokio::fs::copy(file, &part)
            .await
            .map_err(|e| Error::Io(part.display().to_string(), e))?;
        tokio::fs::rename(&part, &dest)
            .await
            .map_err(|e| Error::Io(dest.display().to_string(), e))?;
        Ok(())
    }

    pub async fn get_to(
        &self,
        segments: &[String],
        target: &Path,
        max_bytes: u64,
        mut progress: impl FnMut(u64, Option<u64>),
    ) -> Result<u64> {
        let src_path = self.path_for(segments)?;
        let meta = tokio::fs::metadata(&src_path)
            .await
            .map_err(|e| Error::Io(src_path.display().to_string(), e))?;
        let total = meta.len();
        if total > max_bytes {
            return Err(Error::Server("The file is larger than allowed".into()));
        }
        if let Some(parent) = target.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| Error::Io(parent.display().to_string(), e))?;
        }
        let mut src = tokio::fs::File::open(&src_path)
            .await
            .map_err(|e| Error::Io(src_path.display().to_string(), e))?;
        let mut dst = tokio::fs::File::create(target)
            .await
            .map_err(|e| Error::Io(target.display().to_string(), e))?;
        let mut buf = vec![0u8; 64 * 1024];
        let mut read_total = 0u64;
        loop {
            let n = src
                .read(&mut buf)
                .await
                .map_err(|e| Error::Io(src_path.display().to_string(), e))?;
            if n == 0 {
                break;
            }
            read_total = read_total.saturating_add(n as u64);
            if read_total > max_bytes {
                return Err(Error::Server("The file is larger than allowed".into()));
            }
            if let Some(slice) = buf.get(..n) {
                dst.write_all(slice)
                    .await
                    .map_err(|e| Error::Io(target.display().to_string(), e))?;
            }
            progress(read_total, Some(total));
        }
        dst.flush()
            .await
            .map_err(|e| Error::Io(target.display().to_string(), e))?;
        Ok(read_total)
    }

    pub async fn get_range(
        &self,
        segments: &[String],
        start: u64,
        end_inclusive: u64,
        max_bytes: u64,
    ) -> Result<RangeResponse> {
        if end_inclusive < start {
            return Err(Error::Config(format!(
                "Invalid byte range {start}-{end_inclusive}"
            )));
        }
        let src_path = self.path_for(segments)?;
        let mut file = tokio::fs::File::open(&src_path)
            .await
            .map_err(|e| Error::Io(src_path.display().to_string(), e))?;
        let file_len = file
            .metadata()
            .await
            .map_err(|e| Error::Io(src_path.display().to_string(), e))?
            .len();
        if start >= file_len {
            return Err(Error::Server(format!(
                "Range start {start} past EOF ({file_len})"
            )));
        }
        let clamped_end = end_inclusive.min(file_len.saturating_sub(1));
        let want = clamped_end.saturating_sub(start).saturating_add(1);
        if want > max_bytes {
            return Err(Error::Server("Range response exceeded size limit".into()));
        }
        let want_usize =
            usize::try_from(want).map_err(|_| Error::Server("Range size overflow".into()))?;
        file.seek(std::io::SeekFrom::Start(start))
            .await
            .map_err(|e| Error::Io(src_path.display().to_string(), e))?;
        let mut buf = vec![0u8; want_usize];
        file.read_exact(&mut buf)
            .await
            .map_err(|e| Error::Io(src_path.display().to_string(), e))?;
        Ok(RangeResponse::Partial(buf))
    }

    pub async fn delete(&self, segments: &[String]) -> Result<()> {
        let p = self.path_for(segments)?;
        match tokio::fs::metadata(&p).await {
            Ok(m) if m.is_dir() => tokio::fs::remove_dir_all(&p)
                .await
                .map_err(|e| Error::Io(p.display().to_string(), e)),
            Ok(_) => tokio::fs::remove_file(&p)
                .await
                .map_err(|e| Error::Io(p.display().to_string(), e)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(Error::Io(p.display().to_string(), e)),
        }
    }

    pub async fn move_to(&self, from: &[String], to: &[String]) -> Result<()> {
        let src = self.path_for(from)?;
        let dst = self.path_for(to)?;
        if tokio::fs::metadata(&src).await.is_err() {
            return Ok(());
        }
        if let Some(parent) = dst.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| Error::Io(parent.display().to_string(), e))?;
        }
        tokio::fs::rename(&src, &dst)
            .await
            .map_err(|e| Error::Io(dst.display().to_string(), e))
    }
}

/// A single (non-dual) concrete storage endpoint: either `LocalMount` or `WebDav`.
#[derive(Debug, Clone)]
pub enum SingleBackend {
    WebDav(WebDav),
    LocalMount(LocalMount),
}

impl From<WebDav> for SingleBackend {
    fn from(v: WebDav) -> Self {
        Self::WebDav(v)
    }
}

impl From<LocalMount> for SingleBackend {
    fn from(v: LocalMount) -> Self {
        Self::LocalMount(v)
    }
}

impl SingleBackend {
    pub fn is_local_mount(&self) -> bool {
        matches!(self, Self::LocalMount(_))
    }

    pub fn local_path_for(&self, segments: &[String]) -> Option<PathBuf> {
        match self {
            Self::LocalMount(m) => m.path_for(segments).ok(),
            Self::WebDav(_) => None,
        }
    }

    pub async fn probe(&self, timeout: Duration) -> bool {
        match self {
            Self::WebDav(d) => d.probe(timeout).await,
            Self::LocalMount(m) => m.probe(timeout).await,
        }
    }

    pub async fn test_connection(&self) -> Result<()> {
        match self {
            Self::WebDav(d) => d.test_connection().await,
            Self::LocalMount(m) => m.test_connection().await,
        }
    }

    pub async fn size_of(&self, segments: &[String]) -> Result<Option<Option<u64>>> {
        match self {
            Self::WebDav(d) => d.size_of(segments).await,
            Self::LocalMount(m) => m.size_of(segments).await,
        }
    }

    pub async fn list(&self, segments: &[String]) -> Result<Vec<RemoteEntry>> {
        match self {
            Self::WebDav(d) => d.list(segments).await,
            Self::LocalMount(m) => m.list(segments).await,
        }
    }

    pub async fn create_collections(&self, segments: &[String]) -> Result<()> {
        match self {
            Self::WebDav(d) => d.create_collections(segments).await,
            Self::LocalMount(m) => m.create_collections(segments).await,
        }
    }

    pub async fn put_file(&self, segments: &[String], file: &Path) -> Result<()> {
        match self {
            Self::WebDav(d) => d.put_file(segments, file).await,
            Self::LocalMount(m) => m.put_file(segments, file).await,
        }
    }

    pub async fn get_to(
        &self,
        segments: &[String],
        target: &Path,
        max_bytes: u64,
        progress: impl FnMut(u64, Option<u64>),
    ) -> Result<u64> {
        match self {
            Self::WebDav(d) => d.get_to(segments, target, max_bytes, progress).await,
            Self::LocalMount(m) => m.get_to(segments, target, max_bytes, progress).await,
        }
    }

    pub async fn get_range(
        &self,
        segments: &[String],
        start: u64,
        end_inclusive: u64,
        max_bytes: u64,
    ) -> Result<RangeResponse> {
        match self {
            Self::WebDav(d) => d.get_range(segments, start, end_inclusive, max_bytes).await,
            Self::LocalMount(m) => m.get_range(segments, start, end_inclusive, max_bytes).await,
        }
    }

    pub async fn delete(&self, segments: &[String]) -> Result<()> {
        match self {
            Self::WebDav(d) => d.delete(segments).await,
            Self::LocalMount(m) => m.delete(segments).await,
        }
    }

    pub async fn move_to(&self, from: &[String], to: &[String]) -> Result<()> {
        match self {
            Self::WebDav(d) => d.move_to(from, to).await,
            Self::LocalMount(m) => m.move_to(from, to).await,
        }
    }
}

/// Dual-endpoint backend: probes `primary` (LAN) with a tight timeout (default 700 ms) and
/// switches silently to `fallback` (Remote/Tailscale) when LAN is unreachable.
#[derive(Debug, Clone)]
pub struct DualBackend {
    primary: SingleBackend,
    fallback: Option<SingleBackend>,
    probe_timeout: Duration,
    mode: Arc<Mutex<EndpointMode>>,
    last_lan_ok: Arc<Mutex<Option<std::time::Instant>>>,
}

const LAN_PROBE_CACHE_TTL: Duration = Duration::from_secs(10);

fn is_failover_error(e: &Error) -> bool {
    !matches!(e, Error::Config(_) | Error::Archive(_))
}

impl DualBackend {
    pub fn new(primary: impl Into<SingleBackend>, fallback: Option<SingleBackend>) -> Self {
        Self::with_timeout(primary, fallback, DEFAULT_LAN_PROBE_TIMEOUT)
    }

    pub fn with_timeout(
        primary: impl Into<SingleBackend>,
        fallback: Option<SingleBackend>,
        probe_timeout: Duration,
    ) -> Self {
        Self {
            primary: primary.into(),
            fallback,
            probe_timeout,
            mode: Arc::new(Mutex::new(EndpointMode::Lan)),
            last_lan_ok: Arc::new(Mutex::new(None)),
        }
    }

    fn lan_probe_is_fresh(&self) -> bool {
        self.last_lan_ok
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some_and(|ts| ts.elapsed() < LAN_PROBE_CACHE_TTL)
    }

    fn mark_lan_ok(&self) {
        *self
            .last_lan_ok
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(std::time::Instant::now());
        self.set_mode(EndpointMode::Lan);
    }

    fn clear_lan_ok(&self) {
        *self
            .last_lan_ok
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    pub fn active_mode(&self) -> EndpointMode {
        *self
            .mode
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn set_mode(&self, next: EndpointMode) {
        *self
            .mode
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = next;
    }

    /// Probes primary (LAN) with `probe_timeout`; if unreachable, probes fallback (Remote).
    /// Updates and returns the newly selected [`EndpointMode`].
    pub async fn reprobe(&self) -> EndpointMode {
        if self.primary.probe(self.probe_timeout).await {
            self.set_mode(EndpointMode::Lan);
            return EndpointMode::Lan;
        }
        if let Some(fb) = &self.fallback {
            let remote_timeout = self.probe_timeout.max(Duration::from_secs(2));
            if fb.probe(remote_timeout).await {
                self.set_mode(EndpointMode::Remote);
                return EndpointMode::Remote;
            }
        }
        self.set_mode(EndpointMode::Offline);
        EndpointMode::Offline
    }

    /// Runs an operation against the primary (LAN) backend first if in LAN mode; on transport
    /// failure, automatically fails over to the Remote fallback and updates [`EndpointMode`].
    async fn with_failover<'a, T, F, Fut>(&'a self, mut op: F) -> Result<T>
    where
        F: FnMut(&'a SingleBackend) -> Fut,
        Fut: std::future::Future<Output = Result<T>>,
    {
        if self.active_mode() == EndpointMode::Remote {
            if let Some(fb) = self.fallback.as_ref() {
                match op(fb).await {
                    Ok(v) => return Ok(v),
                    Err(e) => {
                        if self.primary.probe(self.probe_timeout).await {
                            self.set_mode(EndpointMode::Lan);
                            return op(&self.primary).await;
                        }
                        self.set_mode(EndpointMode::Offline);
                        return Err(e);
                    }
                }
            }
        }

        let primary_res = if self.fallback.is_some() && !self.lan_probe_is_fresh() {
            if self.primary.probe(self.probe_timeout).await {
                self.mark_lan_ok();
                op(&self.primary).await
            } else {
                self.clear_lan_ok();
                Err(Error::Server("LAN endpoint unreachable".into()))
            }
        } else {
            op(&self.primary).await
        };

        match primary_res {
            Ok(v) => {
                self.mark_lan_ok();
                Ok(v)
            }
            Err(primary_err) => {
                if !is_failover_error(&primary_err) {
                    return Err(primary_err);
                }
                self.clear_lan_ok();
                let Some(fb) = self.fallback.as_ref() else {
                    self.set_mode(EndpointMode::Offline);
                    return Err(primary_err);
                };
                match op(fb).await {
                    Ok(v) => {
                        self.set_mode(EndpointMode::Remote);
                        Ok(v)
                    }
                    Err(fb_err) => {
                        self.set_mode(EndpointMode::Offline);
                        Err(fb_err)
                    }
                }
            }
        }
    }
}

/// Unified storage backend used by `RemoteIndex`, `Mirror`, `UploadQueue`, and `RemoteCbzStream`.
#[derive(Debug, Clone)]
pub enum Backend {
    WebDav(WebDav),
    LocalMount(LocalMount),
    Dual(DualBackend),
}

impl From<WebDav> for Backend {
    fn from(v: WebDav) -> Self {
        Self::WebDav(v)
    }
}

impl From<LocalMount> for Backend {
    fn from(v: LocalMount) -> Self {
        Self::LocalMount(v)
    }
}

impl From<DualBackend> for Backend {
    fn from(v: DualBackend) -> Self {
        Self::Dual(v)
    }
}

impl Backend {
    pub fn mode(&self) -> EndpointMode {
        match self {
            Self::WebDav(_) | Self::LocalMount(_) => EndpointMode::Lan,
            Self::Dual(d) => d.active_mode(),
        }
    }

    pub fn is_local_mount(&self) -> bool {
        match self {
            Self::LocalMount(_) => true,
            Self::WebDav(_) => false,
            Self::Dual(d) => d.active_mode() == EndpointMode::Lan && d.primary.is_local_mount(),
        }
    }

    /// If backed by a direct local mount, returns the OS file path for `segments` without copying.
    pub fn local_path_for(&self, segments: &[String]) -> Option<PathBuf> {
        match self {
            Self::LocalMount(m) => m.path_for(segments).ok(),
            Self::WebDav(_) => None,
            Self::Dual(d) if d.active_mode() == EndpointMode::Lan => {
                d.primary.local_path_for(segments)
            }
            Self::Dual(_) => None,
        }
    }

    pub async fn probe(&self, timeout: Duration) -> bool {
        match self {
            Self::WebDav(d) => d.probe(timeout).await,
            Self::LocalMount(m) => m.probe(timeout).await,
            Self::Dual(d) => d.reprobe().await != EndpointMode::Offline,
        }
    }

    pub async fn test_connection(&self) -> Result<()> {
        match self {
            Self::WebDav(d) => d.test_connection().await,
            Self::LocalMount(m) => m.test_connection().await,
            Self::Dual(d) => d.with_failover(|b| b.test_connection()).await,
        }
    }

    pub async fn size_of(&self, segments: &[String]) -> Result<Option<Option<u64>>> {
        match self {
            Self::WebDav(d) => d.size_of(segments).await,
            Self::LocalMount(m) => m.size_of(segments).await,
            Self::Dual(d) => d.with_failover(|b| b.size_of(segments)).await,
        }
    }

    pub async fn list(&self, segments: &[String]) -> Result<Vec<RemoteEntry>> {
        match self {
            Self::WebDav(d) => d.list(segments).await,
            Self::LocalMount(m) => m.list(segments).await,
            Self::Dual(d) => d.with_failover(|b| b.list(segments)).await,
        }
    }

    pub async fn create_collections(&self, segments: &[String]) -> Result<()> {
        match self {
            Self::WebDav(d) => d.create_collections(segments).await,
            Self::LocalMount(m) => m.create_collections(segments).await,
            Self::Dual(d) => d.with_failover(|b| b.create_collections(segments)).await,
        }
    }

    pub async fn put_file(&self, segments: &[String], file: &Path) -> Result<()> {
        match self {
            Self::WebDav(d) => d.put_file(segments, file).await,
            Self::LocalMount(m) => m.put_file(segments, file).await,
            Self::Dual(d) => d.with_failover(|b| b.put_file(segments, file)).await,
        }
    }

    pub async fn get_to(
        &self,
        segments: &[String],
        target: &Path,
        max_bytes: u64,
        mut progress: impl FnMut(u64, Option<u64>),
    ) -> Result<u64> {
        match self {
            Self::WebDav(d) => d.get_to(segments, target, max_bytes, progress).await,
            Self::LocalMount(m) => m.get_to(segments, target, max_bytes, progress).await,
            Self::Dual(d) => {
                let mode = if d.active_mode() == EndpointMode::Offline {
                    d.reprobe().await
                } else {
                    d.active_mode()
                };
                if mode == EndpointMode::Remote {
                    if let Some(fb) = d.fallback.as_ref() {
                        match fb.get_to(segments, target, max_bytes, &mut progress).await {
                            Ok(n) => return Ok(n),
                            Err(e) => {
                                if d.primary.probe(d.probe_timeout).await {
                                    d.mark_lan_ok();
                                    return d
                                        .primary
                                        .get_to(segments, target, max_bytes, progress)
                                        .await;
                                }
                                d.set_mode(EndpointMode::Offline);
                                return Err(e);
                            }
                        }
                    }
                }
                let primary_ok = if d.fallback.is_some() && !d.lan_probe_is_fresh() {
                    if d.primary.probe(d.probe_timeout).await {
                        d.mark_lan_ok();
                        true
                    } else {
                        d.clear_lan_ok();
                        false
                    }
                } else {
                    true
                };
                let primary_res = if primary_ok {
                    d.primary
                        .get_to(segments, target, max_bytes, &mut progress)
                        .await
                } else {
                    Err(Error::Server("LAN endpoint unreachable".into()))
                };
                match primary_res {
                    Ok(n) => {
                        d.mark_lan_ok();
                        Ok(n)
                    }
                    Err(e) => {
                        if !is_failover_error(&e) {
                            return Err(e);
                        }
                        d.clear_lan_ok();
                        if let Some(fb) = d.fallback.as_ref() {
                            let res = fb.get_to(segments, target, max_bytes, progress).await;
                            if res.is_ok() {
                                d.set_mode(EndpointMode::Remote);
                            } else {
                                d.set_mode(EndpointMode::Offline);
                            }
                            res
                        } else {
                            d.set_mode(EndpointMode::Offline);
                            Err(e)
                        }
                    }
                }
            }
        }
    }

    pub async fn get_range(
        &self,
        segments: &[String],
        start: u64,
        end_inclusive: u64,
        max_bytes: u64,
    ) -> Result<RangeResponse> {
        match self {
            Self::WebDav(d) => d.get_range(segments, start, end_inclusive, max_bytes).await,
            Self::LocalMount(m) => m.get_range(segments, start, end_inclusive, max_bytes).await,
            Self::Dual(d) => {
                d.with_failover(|b| b.get_range(segments, start, end_inclusive, max_bytes))
                    .await
            }
        }
    }

    pub async fn delete(&self, segments: &[String]) -> Result<()> {
        match self {
            Self::WebDav(d) => d.delete(segments).await,
            Self::LocalMount(m) => m.delete(segments).await,
            Self::Dual(d) => d.with_failover(|b| b.delete(segments)).await,
        }
    }

    pub async fn move_to(&self, from: &[String], to: &[String]) -> Result<()> {
        match self {
            Self::WebDav(d) => d.move_to(from, to).await,
            Self::LocalMount(m) => m.move_to(from, to).await,
            Self::Dual(d) => d.with_failover(|b| b.move_to(from, to)).await,
        }
    }
}
