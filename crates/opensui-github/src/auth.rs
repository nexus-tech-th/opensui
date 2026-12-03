use opensui_forge::CredentialReference;
use zeroize::Zeroize;

/// GitHub credential material kept in memory only. `Debug` intentionally redacts the token.
#[derive(Clone)]
pub struct GitHubCredential {
    token: String,
    pub reference: CredentialReference,
}

impl GitHubCredential {
    pub fn new(token: impl Into<String>, reference: CredentialReference) -> Self {
        Self {
            token: token.into(),
            reference,
        }
    }

    pub fn app_installation(
        token: impl Into<String>,
        actor_login: impl Into<String>,
        fingerprint: impl Into<String>,
    ) -> Self {
        Self::new(
            token,
            CredentialReference {
                secret_ref: "github-app-installation".into(),
                fingerprint: fingerprint.into(),
                account_kind: "app".into(),
                actor_login: actor_login.into(),
                scopes: vec![],
            },
        )
    }

    pub fn oauth_user(
        token: impl Into<String>,
        actor_login: impl Into<String>,
        fingerprint: impl Into<String>,
    ) -> Self {
        Self::new(
            token,
            CredentialReference {
                secret_ref: "github-oauth-user".into(),
                fingerprint: fingerprint.into(),
                account_kind: "oauth_user".into(),
                actor_login: actor_login.into(),
                scopes: vec![],
            },
        )
    }

    pub fn token(&self) -> &str {
        &self.token
    }
}

impl Drop for GitHubCredential {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

impl std::fmt::Debug for GitHubCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitHubCredential")
            .field("reference", &self.reference)
            .field("token", &"[REDACTED]")
            .finish()
    }
}
