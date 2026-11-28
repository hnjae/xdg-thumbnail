// SPDX-License-Identifier: MPL-2.0
// SPDX-FileCopyrightText: 2026 KIM Hyunjae

use std::path::{Path, PathBuf};

use thiserror::Error;

/// Filesystem operation that failed.
///
/// This is the typed counterpart of the diagnostic text in [`ThumbnailError::Io`]. Callers match
/// these variants to classify a failure; the message wording is not part of the contract.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum IoOperation {
    /// Opening a local original for reading.
    OpenOriginal,
    /// Reading original metadata.
    ReadOriginalMetadata,
    /// Checking that the original is a regular file.
    InspectOriginalFileType,
    /// Creating parent cache directories.
    CreateParentCacheDirectories,
    /// Creating a cache directory.
    CreateCacheDirectory,
    /// Setting cache directory permissions.
    SetCacheDirectoryPermissions,
    /// Inspecting a cache directory.
    InspectCacheDirectory,
    /// Scanning a cache directory or one of its entries.
    ScanCacheDirectory,
    /// Reading a thumbnail cache entry.
    ReadCacheEntry,
    /// Reading a shared thumbnail cache entry.
    ReadSharedCacheEntry,
    /// Creating a temporary thumbnail file.
    CreateTemporaryFile,
    /// Writing a temporary thumbnail file.
    WriteTemporaryFile,
    /// Setting temporary thumbnail file permissions.
    SetTemporaryFilePermissions,
    /// Syncing a temporary thumbnail file.
    SyncTemporaryFile,
    /// Publishing a thumbnail cache entry.
    PublishCacheEntry,
    /// Removing a cache entry.
    RemoveCacheEntry,
}

impl IoOperation {
    const fn description(self) -> &'static str {
        match self {
            Self::OpenOriginal => "open original for reading",
            Self::ReadOriginalMetadata => "read original metadata",
            Self::InspectOriginalFileType => "inspect original file type",
            Self::CreateParentCacheDirectories => "create parent thumbnail cache directories",
            Self::CreateCacheDirectory => "create thumbnail cache directory",
            Self::SetCacheDirectoryPermissions => "set thumbnail cache directory permissions",
            Self::InspectCacheDirectory => "inspect thumbnail cache directory",
            Self::ScanCacheDirectory => "scan thumbnail cache directory",
            Self::ReadCacheEntry => "read thumbnail cache entry",
            Self::ReadSharedCacheEntry => "read shared thumbnail cache entry",
            Self::CreateTemporaryFile => "create thumbnail temporary file",
            Self::WriteTemporaryFile => "write thumbnail temporary file",
            Self::SetTemporaryFilePermissions => "set thumbnail temporary file permissions",
            Self::SyncTemporaryFile => "sync thumbnail temporary file",
            Self::PublishCacheEntry => "publish thumbnail cache entry",
            Self::RemoveCacheEntry => "remove cache entry",
        }
    }
}

impl std::fmt::Display for IoOperation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.description())
    }
}

/// Why a rendered thumbnail input cannot be used.
///
/// This is the typed counterpart of the diagnostic reason in
/// [`ThumbnailError::UnsupportedRenderedThumbnail`]. Callers match these variants instead of
/// reading the diagnostic text.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum RenderedThumbnailProblem {
    /// The input is an animated PNG.
    AnimatedInput,
    /// The input encoding cannot be represented in a thumbnail entry.
    UnsupportedFormat,
    /// The image exceeds a resource or addressable-size limit.
    ResourceLimit,
    /// The caller-supplied raw image description is invalid.
    InvalidInput,
    /// The pipeline could not process data it had already validated.
    InternalInvariant,
}

impl std::fmt::Display for RenderedThumbnailProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::AnimatedInput => "animated PNG input is unsupported",
            Self::UnsupportedFormat => "input encoding cannot be represented in a thumbnail",
            Self::ResourceLimit => "image exceeds a resource or addressable-size limit",
            Self::InvalidInput => "caller-supplied image description is invalid",
            Self::InternalInvariant => "validated pipeline data could not be processed",
        })
    }
}

fn io_location(operation: IoOperation, path: Option<&Path>) -> String {
    path.map_or_else(
        || operation.description().to_owned(),
        |path| format!("{operation} {}", path.display()),
    )
}

/// Problem found in an explicitly supplied cache root path.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum CacheRootProblem {
    /// The supplied cache root is not absolute.
    NotAbsolute,
}

impl std::fmt::Display for CacheRootProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotAbsolute => "path is not absolute",
        })
    }
}

/// Problem found in an explicitly supplied cache entry path.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum CachePathProblem {
    /// The supplied cache entry path has no parent directory.
    MissingParentDirectory,
}

impl std::fmt::Display for CachePathProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::MissingParentDirectory => "path has no parent directory",
        })
    }
}

/// Privacy or type problem found in an existing personal-cache directory.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum CacheDirectoryProblem {
    /// The directory path is a symbolic link.
    Symlink,
    /// The path exists but is not a directory.
    NotDirectory,
    /// The directory is not owned by the current user.
    WrongOwner,
    /// The directory grants group or other access.
    GroupOrOtherAccessible,
}

impl std::fmt::Display for CacheDirectoryProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Symlink => "directory is a symlink",
            Self::NotDirectory => "path is not a directory",
            Self::WrongOwner => "directory is not owned by the current user",
            Self::GroupOrOtherAccessible => "directory grants group or other access",
        })
    }
}

/// Errors returned by thumbnail cache identity and filesystem operations.
///
/// Reason strings carried by variants are diagnostic text for humans and logs. They are not stable
/// machine-matchable API values; callers should use structured variants and typed validation
/// problems for control flow.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ThumbnailError {
    /// A URI or filename input is not valid for the requested thumbnail context.
    #[error("invalid thumbnail URI identity: {reason}")]
    #[non_exhaustive]
    InvalidUriIdentity {
        /// Diagnostic reason.
        reason: &'static str,
    },
    /// A cache namespace is not valid for filesystem use.
    #[error("invalid cache namespace: {reason}")]
    #[non_exhaustive]
    InvalidNamespace {
        /// Diagnostic reason.
        reason: &'static str,
    },
    /// The cache root could not be resolved from XDG environment variables.
    #[error("cache root could not be resolved: {reason}")]
    #[non_exhaustive]
    CacheRootUnavailable {
        /// Diagnostic reason.
        reason: &'static str,
    },
    /// An explicitly supplied cache root path is invalid.
    #[error("invalid cache root {path:?}: {problem}")]
    #[non_exhaustive]
    InvalidCacheRoot {
        /// Invalid cache root path.
        path: PathBuf,
        /// Typed root problem.
        problem: CacheRootProblem,
    },
    /// An explicitly computed cache entry path is invalid.
    #[error("invalid cache path {path:?}: {problem}")]
    #[non_exhaustive]
    InvalidCachePath {
        /// Invalid cache entry path.
        path: PathBuf,
        /// Typed path problem.
        problem: CachePathProblem,
    },
    /// An existing cache directory violates thumbnail cache privacy requirements.
    #[error("insecure cache directory {path:?}: {problem}")]
    #[non_exhaustive]
    InsecureCacheDirectory {
        /// Existing directory path.
        path: PathBuf,
        /// Typed directory problem.
        problem: CacheDirectoryProblem,
    },
    /// Filesystem I/O failed.
    #[error("{}: {source}", io_location(*operation, path.as_deref()))]
    #[non_exhaustive]
    Io {
        /// Operation that failed.
        operation: IoOperation,
        /// Path involved in the operation, when available.
        path: Option<PathBuf>,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },
    /// PNG data could not be decoded or encoded.
    #[error("png error: {message}")]
    #[non_exhaustive]
    Png {
        /// PNG diagnostic message.
        message: String,
    },
    /// Thumbnail metadata is invalid.
    #[error("invalid thumbnail metadata: {reason}")]
    #[non_exhaustive]
    InvalidMetadata {
        /// Diagnostic reason.
        reason: &'static str,
    },
    /// Rendered thumbnail bytes are unsupported.
    #[error("unsupported rendered thumbnail: {reason}")]
    #[non_exhaustive]
    UnsupportedRenderedThumbnail {
        /// Typed problem kind.
        problem: RenderedThumbnailProblem,
        /// Diagnostic reason.
        reason: &'static str,
    },
    /// PNG parsing or thumbnail normalization would exceed configured resource limits.
    #[error("resource limit exceeded: {reason}")]
    #[non_exhaustive]
    ResourceLimitExceeded {
        /// Diagnostic reason.
        reason: &'static str,
    },
    /// Cache entry removal was refused by safety checks.
    #[error("refused to remove cache entry: {reason}")]
    #[non_exhaustive]
    UnsafeRemoval {
        /// Diagnostic reason.
        reason: &'static str,
    },
}

impl ThumbnailError {
    pub(crate) const fn invalid_uri(reason: &'static str) -> Self {
        Self::InvalidUriIdentity { reason }
    }

    pub(crate) const fn invalid_namespace(reason: &'static str) -> Self {
        Self::InvalidNamespace { reason }
    }

    pub(crate) const fn cache_root_unavailable(reason: &'static str) -> Self {
        Self::CacheRootUnavailable { reason }
    }

    pub(crate) const fn invalid_metadata(reason: &'static str) -> Self {
        Self::InvalidMetadata { reason }
    }

    pub(crate) const fn unsupported_rendered_thumbnail(
        problem: RenderedThumbnailProblem,
        reason: &'static str,
    ) -> Self {
        Self::UnsupportedRenderedThumbnail { problem, reason }
    }

    pub(crate) const fn resource_limit_exceeded(reason: &'static str) -> Self {
        Self::ResourceLimitExceeded { reason }
    }

    pub(crate) const fn unsafe_removal(reason: &'static str) -> Self {
        Self::UnsafeRemoval { reason }
    }

    pub(crate) fn png(message: impl Into<String>) -> Self {
        Self::Png {
            message: message.into(),
        }
    }

    pub(crate) fn io(
        operation: IoOperation,
        path: impl Into<Option<PathBuf>>,
        source: std::io::Error,
    ) -> Self {
        Self::Io {
            operation,
            path: path.into(),
            source,
        }
    }
}

/// Result type used by this crate.
pub type Result<T, E = ThumbnailError> = std::result::Result<T, E>;
