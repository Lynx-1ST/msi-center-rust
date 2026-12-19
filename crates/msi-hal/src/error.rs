use thiserror::Error;

/// Unified error type for `msi-hal` hardware and Win32 operations.
#[derive(Debug, Error)]
pub enum HalError {
    #[error("Administrator privileges required: {0}")]
    AccessDenied(String),

    #[error("Hardware driver unavailable: {0}")]
    DriverUnavailable(String),

    #[error("Required system library not found: {0}")]
    LibraryNotFound(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Win32 API error ({code:#010x}): {context}")]
    Win32 { code: u32, context: String },

    #[error("NVAPI error ({code}): {context}")]
    NvApi { code: i32, context: String },

    #[error("Unsupported hardware or operation: {0}")]
    Unsupported(String),

    #[error("{0}")]
    Other(String),
}

pub type HalResult<T> = Result<T, HalError>;
