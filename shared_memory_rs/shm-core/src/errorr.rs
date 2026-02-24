use thiserror::Error;

#[derive(Debug, Error)]
pub enum ShmError {
    #[error("mmap failed: {0}")]
    MmapFailed(String),

    #[error("device too small: need {need} bytes, got {got}")]
    DeviceTooSmall { need: usize, got: usize },

    #[error("bad magic: expected {expected:#010x}, got {got:#010x}")]
    BadMagic { expected: u32, got: u32 },

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("region not initialized — call init() first")]
    NotInitialized,

    #[error("region already initialized")]
    AlreadyInitialized,
}

pub type Result<T> = std::result::Result<T, ShmError>;
