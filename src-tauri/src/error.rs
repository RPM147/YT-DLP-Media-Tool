use serde::ser::SerializeStruct;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Value, json};
use thiserror::Error;

pub type AppResult<T> = Result<T, AppError>;

/// Structured, serializable error representation exposed over Tauri IPC.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SerializedAppError {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

/// Canonical backend error type for RPM's Media Tool v3.
#[derive(Debug, Error)]
pub enum AppError {
    #[error("COOKIE_DB_LOCKED: {browser} ({detail})")]
    CookieDbLocked { browser: String, detail: String },

    #[error("Speech recognition is not installed. Download a model in Settings.")]
    SpeechNotInstalled,

    #[error("Operation cancelled")]
    Cancelled,

    #[error("Required tool missing: {tool} ({detail})")]
    ToolMissing { tool: String, detail: String },

    #[error("SHA256 checksum mismatch for {artifact}: expected {expected}, got {actual}")]
    ChecksumMismatch {
        artifact: String,
        expected: String,
        actual: String,
    },

    #[error("Validation error: {0}")]
    Validation(String),

    #[error("Network error: {0}")]
    Network(String),

    #[error("Process error: {0}")]
    Process(String),

    #[error("Archive error: {0}")]
    Archive(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Database error: {0}")]
    Db(#[from] rusqlite::Error),

    #[error("Serialization error: {0}")]
    Serialization(#[from] serde_json::Error),

    #[error("Internal error: {0}")]
    Internal(String),
}

impl AppError {
    /// Stable machine-readable error code for frontend i18n and modal dispatch.
    pub fn code(&self) -> &'static str {
        match self {
            Self::CookieDbLocked { .. } => "COOKIE_DB_LOCKED",
            Self::SpeechNotInstalled => "SPEECH_NOT_INSTALLED",
            Self::Cancelled => "CANCELLED",
            Self::ToolMissing { .. } => "TOOL_MISSING",
            Self::ChecksumMismatch { .. } => "CHECKSUM_MISMATCH",
            Self::Validation(_) => "VALIDATION_ERROR",
            Self::Network(_) => "NETWORK_ERROR",
            Self::Process(_) => "PROCESS_ERROR",
            Self::Archive(_) => "ARCHIVE_ERROR",
            Self::Io(_) => "IO_ERROR",
            Self::Db(_) => "DB_ERROR",
            Self::Serialization(_) => "SERIALIZATION_ERROR",
            Self::Internal(_) => "INTERNAL_ERROR",
        }
    }

    pub fn details(&self) -> Option<Value> {
        match self {
            Self::CookieDbLocked { browser, detail } => Some(json!({
                "browser": browser,
                "detail": detail,
            })),
            Self::ToolMissing { tool, detail } => Some(json!({
                "tool": tool,
                "detail": detail,
            })),
            Self::ChecksumMismatch {
                artifact,
                expected,
                actual,
            } => Some(json!({
                "artifact": artifact,
                "expected": expected,
                "actual": actual,
            })),
            _ => None,
        }
    }

    pub fn to_serialized(&self) -> SerializedAppError {
        SerializedAppError {
            code: self.code().to_string(),
            message: self.to_string(),
            details: self.details(),
        }
    }
}

impl Serialize for AppError {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let details = self.details();
        let field_count = if details.is_some() { 3 } else { 2 };
        let mut state = serializer.serialize_struct("AppError", field_count)?;
        state.serialize_field("code", self.code())?;
        state.serialize_field("message", &self.to_string())?;
        if let Some(details) = details {
            state.serialize_field("details", &details)?;
        }
        state.end()
    }
}

impl From<reqwest::Error> for AppError {
    fn from(err: reqwest::Error) -> Self {
        Self::Network(err.to_string())
    }
}

impl From<zip::result::ZipError> for AppError {
    fn from(err: zip::result::ZipError) -> Self {
        Self::Archive(err.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_db_locked_serializes_with_expected_code_and_details() {
        let err = AppError::CookieDbLocked {
            browser: "chrome".to_string(),
            detail: "database is locked".to_string(),
        };
        let encoded = serde_json::to_value(&err).expect("serialize error");
        assert_eq!(encoded["code"], "COOKIE_DB_LOCKED");
        assert!(
            encoded["message"]
                .as_str()
                .expect("message")
                .contains("COOKIE_DB_LOCKED")
        );
        assert_eq!(encoded["details"]["browser"], "chrome");
        assert_eq!(encoded["details"]["detail"], "database is locked");
    }

    #[test]
    fn checksum_mismatch_serializes_with_hashes() {
        let err = AppError::ChecksumMismatch {
            artifact: "yt-dlp.exe".to_string(),
            expected: "aaa".to_string(),
            actual: "bbb".to_string(),
        };
        let decoded: SerializedAppError =
            serde_json::from_value(serde_json::to_value(&err).expect("serialize"))
                .expect("deserialize");
        assert_eq!(decoded.code, "CHECKSUM_MISMATCH");
        let details = decoded.details.expect("details");
        assert_eq!(details["artifact"], "yt-dlp.exe");
        assert_eq!(details["expected"], "aaa");
        assert_eq!(details["actual"], "bbb");
    }

    #[test]
    fn simple_variants_omit_details_and_preserve_codes() {
        let cases = [
            (AppError::Cancelled, "CANCELLED"),
            (AppError::Validation("bad input".into()), "VALIDATION_ERROR"),
            (AppError::Network("timeout".into()), "NETWORK_ERROR"),
            (AppError::Process("spawn failed".into()), "PROCESS_ERROR"),
            (AppError::Archive("bad zip".into()), "ARCHIVE_ERROR"),
            (
                AppError::Io(std::io::Error::new(std::io::ErrorKind::NotFound, "missing")),
                "IO_ERROR",
            ),
            (AppError::Db(rusqlite::Error::InvalidQuery), "DB_ERROR"),
            (AppError::Internal("oops".into()), "INTERNAL_ERROR"),
        ];

        for (err, expected_code) in cases {
            assert_eq!(err.code(), expected_code);
            let encoded = serde_json::to_value(&err).expect("serialize");
            assert_eq!(encoded["code"], expected_code);
            assert!(encoded.get("details").is_none());
            assert!(!encoded["message"].as_str().expect("message").is_empty());
        }
    }

    #[test]
    fn tool_missing_includes_tool_details() {
        let err = AppError::ToolMissing {
            tool: "deno".to_string(),
            detail: "not found in app dir, AppData, or PATH".to_string(),
        };
        let encoded = serde_json::to_value(&err).expect("serialize");
        assert_eq!(encoded["code"], "TOOL_MISSING");
        assert_eq!(encoded["details"]["tool"], "deno");
    }
}
