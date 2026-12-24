//! Targets with neither a Unix mode nor a Windows access list: every call
//! refuses, since a file made here could not be shown to be private.

use std::fs::File;
use std::path::Path;

use super::{Owner, PrivateError, Want};

/// Refused.
pub(super) fn create_dir(_path: &Path) -> Result<(), PrivateError> {
    Err(PrivateError::Unsupported)
}

/// Refused.
pub(super) fn create_file(_path: &Path) -> Result<File, PrivateError> {
    Err(PrivateError::Unsupported)
}

/// Refused.
pub(super) fn open(_path: &Path, _want: Want) -> Result<File, PrivateError> {
    Err(PrivateError::Unsupported)
}

/// Refused.
pub(super) fn check(_file: &File) -> Result<Owner, PrivateError> {
    Err(PrivateError::Unsupported)
}
