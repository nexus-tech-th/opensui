use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use opensui_vault::RedactionRegistry;
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use uuid::Uuid;

use crate::error::{SandboxError, SandboxResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
    Screenshot,
    Video,
    Log,
    Trace,
    Diff,
    TestReport,
    Recording,
    Archive,
    Other,
}

impl ArtifactKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Screenshot => "SCREENSHOT",
            Self::Video => "VIDEO",
            Self::Log => "LOG",
            Self::Trace => "TRACE",
            Self::Diff => "DIFF",
            Self::TestReport => "TEST_REPORT",
            Self::Recording => "RECORDING",
            Self::Archive => "ARCHIVE",
            Self::Other => "OTHER",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArtifactRef {
    pub id: String,
    pub artifact_hash: String,
    pub kind: ArtifactKind,
    pub storage_uri: String,
    pub storage_path: PathBuf,
    pub mime_type: Option<String>,
    pub byte_size: u64,
    pub metadata: serde_json::Value,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default)]
pub struct ArtifactLinks {
    pub verification_run_id: Option<String>,
    pub thread_id: Option<String>,
    pub mission_id: Option<String>,
    pub mission_item_id: Option<String>,
    pub attempt_id: Option<String>,
    pub created_by: Option<String>,
    pub expires_at: Option<DateTime<Utc>>,
}

/// Content-addressed artifact store. Large verification bytes live on disk in
/// `<root>/<blake3-prefix>/<blake3>` rather than in SQLite; SQLite stores only
/// verifiable metadata and lineage.
#[derive(Debug, Clone)]
pub struct ArtifactStore {
    root_dir: PathBuf,
    redaction: RedactionRegistry,
}

impl ArtifactStore {
    pub fn new(root_dir: impl Into<PathBuf>, redaction: RedactionRegistry) -> Self {
        Self {
            root_dir: root_dir.into(),
            redaction,
        }
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    pub fn redaction(&self) -> &RedactionRegistry {
        &self.redaction
    }

    /// Store text after applying the centralized redaction registry. Use this for
    /// logs, diffs, traces, test reports, browser console output, and other text artifacts.
    pub async fn put_text(
        &self,
        kind: ArtifactKind,
        text: &str,
        mime_type: Option<&str>,
        metadata: serde_json::Value,
    ) -> SandboxResult<ArtifactRef> {
        let redacted = self.redaction.redact_text(text);
        self.put_bytes(kind, redacted.as_bytes(), mime_type, metadata)
            .await
    }

    /// Store binary bytes. Callers must use `put_text` for text so registered secrets
    /// are redacted before bytes reach durable storage.
    pub async fn put_bytes(
        &self,
        kind: ArtifactKind,
        bytes: &[u8],
        mime_type: Option<&str>,
        metadata: serde_json::Value,
    ) -> SandboxResult<ArtifactRef> {
        let digest = blake3::hash(bytes);
        let hex = digest.to_hex().to_string();
        let prefix = &hex[..2];
        let dir = self.root_dir.join(prefix);
        tokio::fs::create_dir_all(&dir).await?;
        let path = dir.join(&hex);

        if path.exists() {
            let existing = tokio::fs::read(&path).await?;
            if blake3::hash(&existing) != digest {
                return Err(SandboxError::InvalidPath(format!(
                    "artifact store corruption detected at {}",
                    path.display()
                )));
            }
        } else {
            write_atomic(&path, bytes).await?;
        }

        let metadata = self.redaction.redact_json(&metadata);
        Ok(ArtifactRef {
            id: format!("art_{}", Uuid::new_v4().simple()),
            artifact_hash: format!("blake3:{hex}"),
            kind,
            storage_uri: format!("file://{}", path.display()),
            storage_path: path,
            mime_type: mime_type.map(str::to_string),
            byte_size: bytes.len() as u64,
            metadata,
            created_at: Utc::now(),
        })
    }

    pub async fn read(&self, artifact_hash: &str) -> SandboxResult<Vec<u8>> {
        let path = self.path_for_hash(artifact_hash)?;
        if !path.exists() {
            return Err(SandboxError::ArtifactNotFound(artifact_hash.to_string()));
        }
        let bytes = tokio::fs::read(&path).await?;
        if format!("blake3:{}", blake3::hash(&bytes).to_hex()) != artifact_hash {
            return Err(SandboxError::InvalidPath(format!(
                "artifact store corruption detected for {artifact_hash}"
            )));
        }
        Ok(bytes)
    }

    pub fn path_for_hash(&self, artifact_hash: &str) -> SandboxResult<PathBuf> {
        let hex = artifact_hash.strip_prefix("blake3:").ok_or_else(|| {
            SandboxError::InvalidPath(format!(
                "artifact hash {artifact_hash} does not use the blake3: prefix"
            ))
        })?;
        if hex.len() != 64 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(SandboxError::InvalidPath(format!(
                "artifact hash {artifact_hash} is not a 64-character BLAKE3 hex digest"
            )));
        }
        Ok(self.root_dir.join(&hex[..2]).join(hex))
    }

    /// Persist artifact metadata to SQLite. Artifact bytes never enter SQLite.
    pub async fn persist_metadata(
        &self,
        pool: &SqlitePool,
        artifact: &ArtifactRef,
        links: ArtifactLinks,
    ) -> SandboxResult<()> {
        let metadata_json = serde_json::to_string(&artifact.metadata)?;
        let created_at = artifact.created_at.to_rfc3339();
        let expires_at = links.expires_at.map(|dt| dt.to_rfc3339());
        sqlx::query(
            r#"
            INSERT INTO artifacts (
                id, artifact_hash, kind, storage_uri, mime_type, byte_size,
                verification_run_id, thread_id, mission_id, mission_item_id, attempt_id,
                created_by, metadata_json, expires_at, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&artifact.id)
        .bind(&artifact.artifact_hash)
        .bind(artifact.kind.as_str())
        .bind(&artifact.storage_uri)
        .bind(&artifact.mime_type)
        .bind(artifact.byte_size as i64)
        .bind(&links.verification_run_id)
        .bind(&links.thread_id)
        .bind(&links.mission_id)
        .bind(&links.mission_item_id)
        .bind(&links.attempt_id)
        .bind(links.created_by.unwrap_or_else(|| "system".to_string()))
        .bind(metadata_json)
        .bind(expires_at)
        .bind(created_at)
        .execute(pool)
        .await?;
        Ok(())
    }

    pub async fn put_text_and_persist(
        &self,
        pool: &SqlitePool,
        kind: ArtifactKind,
        text: &str,
        mime_type: Option<&str>,
        metadata: serde_json::Value,
        links: ArtifactLinks,
    ) -> SandboxResult<ArtifactRef> {
        let artifact = self.put_text(kind, text, mime_type, metadata).await?;
        self.persist_metadata(pool, &artifact, links).await?;
        Ok(artifact)
    }

    /// Deterministic manifest hash over artifact identity, kind, and byte size.
    pub fn manifest_hash(artifacts: &[ArtifactRef]) -> String {
        let mut rows: Vec<String> = artifacts
            .iter()
            .map(|artifact| {
                format!(
                    "{}|{}|{}",
                    artifact.artifact_hash,
                    artifact.kind.as_str(),
                    artifact.byte_size
                )
            })
            .collect();
        rows.sort();
        let canonical = rows.join("\n");
        format!("blake3:{}", blake3::hash(canonical.as_bytes()).to_hex())
    }
}

async fn write_atomic(path: &Path, bytes: &[u8]) -> SandboxResult<()> {
    let tmp = path.with_file_name(format!(
        ".{}.tmp-{}",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("artifact"),
        Uuid::new_v4().simple()
    ));
    tokio::fs::write(&tmp, bytes).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = tokio::fs::metadata(&tmp).await?.permissions();
        permissions.set_mode(0o600);
        tokio::fs::set_permissions(&tmp, permissions).await?;
    }
    match tokio::fs::rename(&tmp, path).await {
        Ok(()) => Ok(()),
        Err(err) if path.exists() => {
            let _ = tokio::fs::remove_file(&tmp).await;
            // Another writer won the race with identical content-addressed bytes.
            let existing = tokio::fs::read(path).await?;
            if existing == bytes {
                Ok(())
            } else {
                Err(err.into())
            }
        }
        Err(err) => Err(err.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stores_redacted_text_content_addressed_under_hash_prefix() {
        let tmp = tempfile::tempdir().unwrap();
        let redaction = RedactionRegistry::new();
        let canary = "sk-artifact-canary-123456";
        redaction.register_secret(canary);
        let store = ArtifactStore::new(tmp.path().join("artifacts"), redaction);

        let artifact = store
            .put_text(
                ArtifactKind::Log,
                &format!("token={canary}\nok"),
                Some("text/plain"),
                serde_json::json!({"source":"test", "secret": canary}),
            )
            .await
            .unwrap();

        let hex = artifact.artifact_hash.strip_prefix("blake3:").unwrap();
        assert_eq!(
            artifact.storage_path,
            tmp.path().join("artifacts").join(&hex[..2]).join(hex)
        );
        let bytes = store.read(&artifact.artifact_hash).await.unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert!(!text.contains(canary));
        assert!(text.contains("[REDACTED_SECRET]"));
        assert!(!artifact.metadata["secret"]
            .as_str()
            .unwrap()
            .contains(canary));
        assert_eq!(artifact.byte_size as usize, text.len());
    }

    #[tokio::test]
    async fn binary_bytes_are_preserved_exactly() {
        let tmp = tempfile::tempdir().unwrap();
        let store = ArtifactStore::new(tmp.path(), RedactionRegistry::new());
        let bytes = [0_u8, 1, 2, 255, 128, 0];
        let artifact = store
            .put_bytes(
                ArtifactKind::Screenshot,
                &bytes,
                Some("image/png"),
                serde_json::json!({}),
            )
            .await
            .unwrap();
        assert_eq!(store.read(&artifact.artifact_hash).await.unwrap(), bytes);
    }

    #[tokio::test]
    async fn manifest_hash_is_deterministic_independent_of_input_order() {
        let tmp = tempfile::tempdir().unwrap();
        let store = ArtifactStore::new(tmp.path(), RedactionRegistry::new());
        let a = store
            .put_bytes(ArtifactKind::Log, b"a", None, serde_json::json!({}))
            .await
            .unwrap();
        let b = store
            .put_bytes(ArtifactKind::Diff, b"b", None, serde_json::json!({}))
            .await
            .unwrap();
        let first = ArtifactStore::manifest_hash(&[a.clone(), b.clone()]);
        let second = ArtifactStore::manifest_hash(&[b, a]);
        assert_eq!(first, second);
        assert!(first.starts_with("blake3:"));
    }

    #[tokio::test]
    async fn read_detects_content_addressed_store_corruption() {
        let tmp = tempfile::tempdir().unwrap();
        let store = ArtifactStore::new(tmp.path(), RedactionRegistry::new());
        let artifact = store
            .put_bytes(ArtifactKind::Log, b"original", None, serde_json::json!({}))
            .await
            .unwrap();
        tokio::fs::write(&artifact.storage_path, b"tampered")
            .await
            .unwrap();
        let err = store.read(&artifact.artifact_hash).await.unwrap_err();
        assert!(err.to_string().contains("corruption"));
    }

    #[tokio::test]
    async fn persists_metadata_to_sqlite_without_artifact_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let store = ArtifactStore::new(tmp.path(), RedactionRegistry::new());
        let db = opensui_db::Database::connect_in_memory().await.unwrap();
        let artifact = store
            .put_text_and_persist(
                db.pool(),
                ArtifactKind::Log,
                "hello artifact",
                Some("text/plain"),
                serde_json::json!({"test": true}),
                ArtifactLinks {
                    mission_id: Some("mis_test".to_string()),
                    mission_item_id: Some("mi_test".to_string()),
                    attempt_id: Some("att_test".to_string()),
                    ..ArtifactLinks::default()
                },
            )
            .await
            .unwrap();

        let row: (String, String, i64, String) = sqlx::query_as(
            "SELECT artifact_hash, kind, byte_size, mission_item_id FROM artifacts WHERE id = ?",
        )
        .bind(&artifact.id)
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_eq!(row.0, artifact.artifact_hash);
        assert_eq!(row.1, "LOG");
        assert_eq!(row.2, artifact.byte_size as i64);
        assert_eq!(row.3, "mi_test");
    }
}
