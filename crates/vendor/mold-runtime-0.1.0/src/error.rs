//! Error and result types for `mold-runtime`.
use thiserror::Error;

/// Unified error type returned by `mold-runtime` pack decoding, streaming, animation, and IK.
#[derive(Debug, Error)]
pub enum RuntimeError {
    /// Invalid binary container payload, out-of-range parameters, or invalid transform/skin data.
    #[error("{0}")]
    Invalid(String),

    /// Filesystem or I/O error while reading a `.moldpack` file.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Convenience result alias for `mold-runtime` operations.
pub type Result<T> = std::result::Result<T, RuntimeError>;

#[inline]
pub(crate) fn invalid(msg: impl Into<String>) -> RuntimeError {
    RuntimeError::Invalid(msg.into())
}
