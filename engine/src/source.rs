//! The transport boundary. The engine knows nothing about MTProto: a `ChunkSource` implementation
//! (for example a grammers adapter around `upload.getFile`) maps protocol responses to
//! [`FetchError`] variants, and the engine implements the policy (retry, flood wait, DC migration).

use async_trait::async_trait;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkRequest {
    pub index: u32,
    pub offset: u64,
    pub limit: u32,
    /// Data center currently believed to hold the file (`None` = account home DC).
    pub dc: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    /// `FLOOD_WAIT_X` / `SLOWMODE_WAIT_X`: the server demands a pause of `seconds`.
    FloodWait { seconds: u64 },
    /// `FILE_MIGRATE_X`: the file lives on `dc`; the authorization must be exported/imported there.
    FileMigrate { dc: u32 },
    /// `upload.fileCdnRedirect` received.
    CdnRedirect,
    /// Network / transport hiccup; safe to retry.
    Transient(String),
    /// `AUTH_KEY_UNREGISTERED`, `SESSION_REVOKED`, `USER_DEACTIVATED`...
    AuthInvalid,
    /// Not retryable (e.g. `FILE_REFERENCE_EXPIRED` without a refresh path, access denied).
    Fatal(String),
}

#[async_trait]
pub trait ChunkSource: Send + Sync + 'static {
    /// Fetch exactly the bytes of one chunk. At end-of-file the server returns fewer than `limit`
    /// bytes; the engine validates the length against the plan.
    async fn fetch(&self, req: &ChunkRequest) -> Result<Vec<u8>, FetchError>;

    /// Make sure the connection to `dc` is authorized (export/import authorization). Called at
    /// most once per DC per engine instance, serialized across workers.
    async fn ensure_dc(&self, _dc: u32) -> Result<(), FetchError> {
        Ok(())
    }
}
