use thiserror::Error;

#[derive(Debug, Error)]
pub enum GitHubError {
    #[error("github transport error: {0}")]
    Transport(String),
    #[error("github api error {status}: {message}")]
    Api { status: u16, message: String },
    #[error("github returned malformed data: {0}")]
    MalformedData(String),
    #[error("github credential unavailable: {0}")]
    CredentialUnavailable(String),
    #[error("forge error: {0}")]
    Forge(#[from] opensui_forge::ForgeError),
}

impl From<reqwest::Error> for GitHubError {
    fn from(value: reqwest::Error) -> Self {
        Self::Transport(value.to_string())
    }
}

impl From<GitHubError> for opensui_forge::ForgeError {
    fn from(value: GitHubError) -> Self {
        match value {
            GitHubError::Transport(message) => Self::Transport(message),
            GitHubError::Api { status, message } if status == 401 || status == 403 => {
                Self::Unauthorized { scope: message }
            }
            GitHubError::Api {
                status: 404,
                message,
            } => Self::NotFound(message),
            GitHubError::Api {
                status: 422,
                message,
            } => Self::UnprocessableEntity { message },
            GitHubError::Api { status, message } => {
                Self::Transport(format!("github api error {status}: {message}"))
            }
            GitHubError::MalformedData(message) => Self::MalformedData(message),
            GitHubError::CredentialUnavailable(message) => Self::Unauthorized { scope: message },
            GitHubError::Forge(error) => error,
        }
    }
}
