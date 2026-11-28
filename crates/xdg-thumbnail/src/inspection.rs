// SPDX-License-Identifier: MPL-2.0
// SPDX-FileCopyrightText: 2026 KIM Hyunjae

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use std::os::unix::fs::MetadataExt;

use crate::png::MAX_CACHE_ENTRY_BYTES;
use crate::{
    CacheEntryProblem, CacheNamespace, FailureNamespace, IoOperation, ParsedThumbnailPng,
    PersonalCacheRoot, PersonalOriginalUri, Result, SharedRelativeOriginalUri, ThumbnailError,
    ThumbnailMetadata, ThumbnailMetadataKey, ThumbnailMetadataProblemKind, ThumbnailSize,
    metadata_problem, push_problem, validate_mime_type,
};

/// Original URI identity parsed from a cache entry.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum OriginalUriIdentity {
    /// Absolute personal-cache URI identity.
    Personal(PersonalOriginalUri),
    /// Shared repository relative URI identity.
    Shared(SharedRelativeOriginalUri),
}

/// Validation confidence and validity for policy-neutral cache inspection.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum CacheEntryInspectionOutcome {
    /// Inspection parsed the entry but did not validate it against an original.
    Unvalidated,
    /// The entry is invalid for inspection or cache-management use.
    Invalid(Vec<CacheEntryProblem>),
}

/// Whether access time was preserved while inspecting an entry.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum AccessTimePreservation {
    /// Inspection preserved access time.
    Preserved,
    /// Inspection may have updated access time.
    NotPreserved,
    /// No content read was needed.
    NotNeeded,
    /// Access-time preservation is unsupported.
    Unsupported,
}

/// Timestamp facts captured for a thumbnail cache entry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ThumbnailTimestamps {
    accessed_at: Option<SystemTime>,
    modified_at: Option<SystemTime>,
    access_time_preserved_during_inspection: AccessTimePreservation,
}

impl ThumbnailTimestamps {
    /// Returns the thumbnail file access time when available.
    #[must_use]
    pub const fn accessed_at(&self) -> Option<SystemTime> {
        self.accessed_at
    }

    /// Returns the thumbnail file modification time when available.
    #[must_use]
    pub const fn modified_at(&self) -> Option<SystemTime> {
        self.modified_at
    }

    /// Returns whether metadata inspection preserved access time.
    #[must_use]
    pub const fn access_time_preserved_during_inspection(&self) -> AccessTimePreservation {
        self.access_time_preserved_during_inspection
    }
}

/// Policy for nonstandard filenames discovered during personal-cache inspection.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum NonstandardEntryPolicy {
    /// Skip nonstandard filenames during inspection.
    #[default]
    Exclude,
    /// Include nonstandard filenames as invalid inspection entries.
    Include,
}

/// Policy-neutral inspection facts for a cache entry.
#[derive(Debug, Eq, PartialEq)]
pub struct CacheEntryInspection {
    outcome: CacheEntryInspectionOutcome,
    original_uri: Option<OriginalUriIdentity>,
    metadata: Option<ThumbnailMetadata>,
    timestamps: ThumbnailTimestamps,
    namespace: CacheNamespace,
    path: PathBuf,
    handle: CacheEntryHandle,
}

impl CacheEntryInspection {
    /// Returns the validation or inspection outcome.
    #[must_use]
    pub const fn outcome(&self) -> &CacheEntryInspectionOutcome {
        &self.outcome
    }

    /// Returns the original URI parsed from metadata when present and valid.
    #[must_use]
    pub const fn original_uri(&self) -> Option<&OriginalUriIdentity> {
        self.original_uri.as_ref()
    }

    /// Returns parsed metadata when the entry was a readable PNG.
    #[must_use]
    pub const fn metadata(&self) -> Option<&ThumbnailMetadata> {
        self.metadata.as_ref()
    }

    /// Returns timestamp facts.
    #[must_use]
    pub const fn timestamps(&self) -> &ThumbnailTimestamps {
        &self.timestamps
    }

    /// Returns the cache namespace.
    #[must_use]
    pub const fn namespace(&self) -> &CacheNamespace {
        &self.namespace
    }

    /// Returns the inspected cache path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns a handle that can safely remove this cache entry.
    #[must_use]
    pub const fn removal_handle(&self) -> &CacheEntryHandle {
        &self.handle
    }

    /// Consumes this inspection and returns its removal handle.
    #[must_use]
    pub fn into_handle(self) -> CacheEntryHandle {
        self.handle
    }

    /// Splits this inspection into its owned facts and removal handle.
    #[must_use]
    pub fn into_parts(self) -> CacheEntryInspectionParts {
        CacheEntryInspectionParts {
            outcome: self.outcome,
            original_uri: self.original_uri,
            metadata: self.metadata,
            timestamps: self.timestamps,
            namespace: self.namespace,
            path: self.path,
            handle: self.handle,
        }
    }
}

/// Owned parts of [`CacheEntryInspection`].
#[derive(Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct CacheEntryInspectionParts {
    /// Validation or inspection outcome.
    pub outcome: CacheEntryInspectionOutcome,
    /// Original URI parsed from metadata when present and valid.
    pub original_uri: Option<OriginalUriIdentity>,
    /// Parsed metadata when the entry was a readable PNG.
    pub metadata: Option<ThumbnailMetadata>,
    /// Timestamp facts.
    pub timestamps: ThumbnailTimestamps,
    /// Cache namespace.
    pub namespace: CacheNamespace,
    /// Inspected cache path.
    pub path: PathBuf,
    /// Safe-removal handle for the inspected cache entry.
    pub handle: CacheEntryHandle,
}

/// File identity recorded when an entry was inspected.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct FileIdentity {
    device: u64,
    inode: u64,
}

/// A handle for a discovered cache entry.
#[derive(Debug, Eq, PartialEq)]
pub struct CacheEntryHandle {
    cache_dir: PathBuf,
    path: PathBuf,
    identity: Option<FileIdentity>,
}

impl CacheEntryHandle {
    pub(crate) const fn new(cache_dir: PathBuf, path: PathBuf) -> Self {
        Self {
            cache_dir,
            path,
            identity: None,
        }
    }

    /// Removes the handled entry after containment, symlink, and identity checks.
    ///
    /// A handle produced by inspection also refuses to remove a file that replaced the inspected
    /// entry after inspection.
    ///
    /// # Errors
    ///
    /// Returns an error when the handled path no longer passes containment, symlink, or
    /// inspected-identity checks or when filesystem removal fails.
    pub fn remove(self) -> Result<()> {
        remove_cache_entry_handle(&self)
    }

    /// Returns the handled path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl PersonalCacheRoot {
    /// Inspects standard successful thumbnail size directories.
    ///
    /// # Errors
    ///
    /// Returns an error when a selected namespace directory cannot be inspected.
    pub fn inspect_thumbnails(
        &self,
        sizes: &[ThumbnailSize],
        nonstandard_entry_policy: NonstandardEntryPolicy,
    ) -> Result<Vec<CacheEntryInspection>> {
        let mut inspections = Vec::new();
        for &size in sizes {
            let namespace = CacheNamespace::Size(size);
            let dir = namespace.directory_under(self.as_path());
            inspect_namespace_dir(
                &dir,
                &namespace,
                nonstandard_entry_policy,
                Some(size),
                &mut inspections,
            )?;
        }
        Ok(inspections)
    }

    /// Inspects direct files in immediate real failure-entry namespaces.
    ///
    /// # Errors
    ///
    /// Returns an error when the failure root or a selected failure namespace cannot be inspected.
    pub fn inspect_failure_entries(
        &self,
        nonstandard_entry_policy: NonstandardEntryPolicy,
    ) -> Result<Vec<CacheEntryInspection>> {
        let fail_root = self.as_path().join("fail");
        let mut inspections = Vec::new();
        let entries = match fs::read_dir(&fail_root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(inspections),
            Err(source) => {
                return Err(ThumbnailError::io(
                    IoOperation::ScanCacheDirectory,
                    Some(fail_root),
                    source,
                ));
            }
        };

        for entry in entries {
            let entry = entry.map_err(|source| {
                ThumbnailError::io(
                    IoOperation::ScanCacheDirectory,
                    Some(fail_root.clone()),
                    source,
                )
            })?;
            let file_type = entry.file_type().map_err(|source| {
                ThumbnailError::io(IoOperation::ScanCacheDirectory, Some(entry.path()), source)
            })?;
            if file_type.is_symlink() || !file_type.is_dir() {
                continue;
            }
            let Some(namespace_name) = entry.file_name().to_str().map(ToOwned::to_owned) else {
                continue;
            };
            let Ok(namespace) = FailureNamespace::new(namespace_name) else {
                continue;
            };
            inspect_namespace_dir(
                &entry.path(),
                &CacheNamespace::Failure(namespace),
                nonstandard_entry_policy,
                None,
                &mut inspections,
            )?;
        }
        Ok(inspections)
    }
}

fn inspect_namespace_dir(
    dir: &Path,
    namespace: &CacheNamespace,
    nonstandard_entry_policy: NonstandardEntryPolicy,
    successful_size: Option<ThumbnailSize>,
    inspections: &mut Vec<CacheEntryInspection>,
) -> Result<()> {
    let metadata = match fs::symlink_metadata(dir) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(source) => {
            return Err(ThumbnailError::io(
                IoOperation::ScanCacheDirectory,
                Some(dir.to_owned()),
                source,
            ));
        }
    };
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Ok(());
    }

    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(source) => {
            return Err(ThumbnailError::io(
                IoOperation::ScanCacheDirectory,
                Some(dir.to_owned()),
                source,
            ));
        }
    };

    for entry in entries {
        let entry = entry.map_err(|source| {
            ThumbnailError::io(
                IoOperation::ScanCacheDirectory,
                Some(dir.to_owned()),
                source,
            )
        })?;
        let path = entry.path();
        let filename = entry.file_name();
        let standard = filename
            .to_str()
            .is_some_and(is_standard_thumbnail_filename);
        if !standard && nonstandard_entry_policy == NonstandardEntryPolicy::Exclude {
            continue;
        }

        let handle = CacheEntryHandle {
            cache_dir: dir.to_owned(),
            path: path.clone(),
            identity: None,
        };
        if standard {
            inspections.push(inspect_cache_entry(
                path,
                namespace.clone(),
                handle,
                successful_size,
            ));
        } else {
            let timestamps = thumbnail_timestamps(&path, AccessTimePreservation::NotNeeded);
            inspections.push(CacheEntryInspection {
                outcome: CacheEntryInspectionOutcome::Invalid(vec![
                    CacheEntryProblem::NonstandardFilename,
                ]),
                original_uri: None,
                metadata: None,
                timestamps,
                namespace: namespace.clone(),
                path,
                handle,
            });
        }
    }
    Ok(())
}

const fn invalid_inspection(
    path: PathBuf,
    namespace: CacheNamespace,
    handle: CacheEntryHandle,
    timestamps: ThumbnailTimestamps,
    problems: Vec<CacheEntryProblem>,
) -> CacheEntryInspection {
    CacheEntryInspection {
        outcome: CacheEntryInspectionOutcome::Invalid(problems),
        original_uri: None,
        metadata: None,
        timestamps,
        namespace,
        path,
        handle,
    }
}

fn inspect_cache_entry(
    path: PathBuf,
    namespace: CacheNamespace,
    mut handle: CacheEntryHandle,
    successful_size: Option<ThumbnailSize>,
) -> CacheEntryInspection {
    let mut timestamps = thumbnail_timestamps(&path, AccessTimePreservation::NotNeeded);
    let Ok(metadata) = fs::symlink_metadata(&path) else {
        return invalid_inspection(
            path,
            namespace,
            handle,
            timestamps,
            vec![CacheEntryProblem::UnreadableEntry],
        );
    };

    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return invalid_inspection(
            path,
            namespace,
            handle,
            timestamps,
            vec![CacheEntryProblem::UnreadableEntry],
        );
    }
    handle.identity = Some(FileIdentity {
        device: metadata.dev(),
        inode: metadata.ino(),
    });
    if metadata.len() > MAX_CACHE_ENTRY_BYTES as u64 {
        return invalid_inspection(
            path,
            namespace,
            handle,
            timestamps,
            vec![CacheEntryProblem::ResourceLimitExceeded],
        );
    }

    let (read, preservation) = read_thumbnail_for_inspection(&path);
    timestamps = thumbnail_timestamps_from_metadata(&metadata, preservation);
    let bytes = match read {
        InspectionRead::Bytes(bytes) => bytes,
        InspectionRead::Unreadable => {
            return invalid_inspection(
                path,
                namespace,
                handle,
                timestamps,
                vec![CacheEntryProblem::UnreadableEntry],
            );
        }
        InspectionRead::TooLarge => {
            return invalid_inspection(
                path,
                namespace,
                handle,
                timestamps,
                vec![CacheEntryProblem::ResourceLimitExceeded],
            );
        }
    };

    let parsed = match ParsedThumbnailPng::parse(&bytes) {
        Ok(parsed) => parsed,
        Err(ThumbnailError::ResourceLimitExceeded { .. }) => {
            return invalid_inspection(
                path,
                namespace,
                handle,
                timestamps,
                vec![CacheEntryProblem::ResourceLimitExceeded],
            );
        }
        Err(_) => {
            return invalid_inspection(
                path,
                namespace,
                handle,
                timestamps,
                vec![CacheEntryProblem::InvalidPngStructure],
            );
        }
    };

    let mut problems =
        successful_size.map_or_else(Vec::new, |size| parsed.conformance_problems(size));
    let original_uri = inspect_required_metadata(&mut problems, parsed.metadata());
    if let Some(OriginalUriIdentity::Personal(uri)) = &original_uri {
        inspect_filename_uri_match(&mut problems, &path, uri);
    }
    let outcome = if problems.is_empty() {
        CacheEntryInspectionOutcome::Unvalidated
    } else {
        CacheEntryInspectionOutcome::Invalid(problems)
    };

    CacheEntryInspection {
        outcome,
        original_uri,
        metadata: Some(parsed.into_metadata()),
        timestamps,
        namespace,
        path,
        handle,
    }
}

fn inspect_required_metadata(
    problems: &mut Vec<CacheEntryProblem>,
    metadata: &ThumbnailMetadata,
) -> Option<OriginalUriIdentity> {
    let mut original_uri = None;
    match metadata.thumb_uri() {
        None => push_problem(
            problems,
            metadata_problem(
                ThumbnailMetadataKey::Uri,
                ThumbnailMetadataProblemKind::MissingRequired,
            ),
        ),
        Some(uri) => match PersonalOriginalUri::from_validated_absolute_uri(uri) {
            Ok(uri) => original_uri = Some(OriginalUriIdentity::Personal(uri)),
            Err(_) => push_problem(
                problems,
                metadata_problem(
                    ThumbnailMetadataKey::Uri,
                    ThumbnailMetadataProblemKind::InvalidSyntax,
                ),
            ),
        },
    }
    match metadata.try_thumb_mtime() {
        Ok(Some(_)) => {}
        Ok(None) => push_problem(
            problems,
            metadata_problem(
                ThumbnailMetadataKey::Mtime,
                ThumbnailMetadataProblemKind::MissingRequired,
            ),
        ),
        Err(_) => push_problem(
            problems,
            metadata_problem(
                ThumbnailMetadataKey::Mtime,
                ThumbnailMetadataProblemKind::InvalidSyntax,
            ),
        ),
    }
    if metadata.try_thumb_size().is_err() {
        push_problem(
            problems,
            metadata_problem(
                ThumbnailMetadataKey::Size,
                ThumbnailMetadataProblemKind::InvalidSyntax,
            ),
        );
    }
    if let Some(mime_type) = metadata.thumb_mime_type() {
        if validate_mime_type(mime_type).is_err() {
            push_problem(
                problems,
                metadata_problem(
                    ThumbnailMetadataKey::MimeType,
                    ThumbnailMetadataProblemKind::InvalidSyntax,
                ),
            );
        }
    }
    original_uri
}

fn inspect_filename_uri_match(
    problems: &mut Vec<CacheEntryProblem>,
    path: &Path,
    uri: &PersonalOriginalUri,
) {
    let Some(filename) = path.file_name().and_then(OsStr::to_str) else {
        push_problem(problems, CacheEntryProblem::UriFilenameMismatch);
        return;
    };
    if filename != uri.thumbnail_file_name() {
        push_problem(problems, CacheEntryProblem::UriFilenameMismatch);
    }
}

/// Outcome of reading a cache entry for policy-neutral inspection.
pub(crate) enum InspectionRead {
    /// The entry was read completely.
    Bytes(Vec<u8>),
    /// The entry could not be opened or read.
    Unreadable,
    /// The entry is larger than [`MAX_CACHE_ENTRY_BYTES`] and was not buffered.
    TooLarge,
}

pub(crate) fn read_thumbnail_for_inspection(
    path: &Path,
) -> (InspectionRead, AccessTimePreservation) {
    read_thumbnail_for_inspection_unix(path)
}

fn read_thumbnail_for_inspection_unix(path: &Path) -> (InspectionRead, AccessTimePreservation) {
    #[cfg(any(target_os = "linux", target_os = "fuchsia"))]
    {
        let flags = rustix::fs::OFlags::RDONLY
            | rustix::fs::OFlags::CLOEXEC
            | rustix::fs::OFlags::NOFOLLOW
            | rustix::fs::OFlags::NOATIME;
        if let Ok(read) = read_thumbnail_with_flags(path, flags) {
            return (read, AccessTimePreservation::Preserved);
        }
    }

    read_thumbnail_and_restore_timestamps(path)
}

fn read_thumbnail_with_flags(
    path: &Path,
    flags: rustix::fs::OFlags,
) -> std::io::Result<InspectionRead> {
    let fd =
        rustix::fs::open(path, flags, rustix::fs::Mode::empty()).map_err(std::io::Error::from)?;
    let mut file = File::from(fd);
    read_capped(&mut file)
}

fn read_thumbnail_and_restore_timestamps(path: &Path) -> (InspectionRead, AccessTimePreservation) {
    let flags =
        rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::CLOEXEC | rustix::fs::OFlags::NOFOLLOW;
    let fd = match rustix::fs::open(path, flags, rustix::fs::Mode::empty()) {
        Ok(fd) => fd,
        Err(_error) => {
            return (
                InspectionRead::Unreadable,
                AccessTimePreservation::Unsupported,
            );
        }
    };
    let mut file = File::from(fd);
    let timestamps = match file.metadata() {
        Ok(metadata) => timestamps_from_unix_metadata(&metadata),
        Err(_error) => {
            return (
                InspectionRead::Unreadable,
                AccessTimePreservation::Unsupported,
            );
        }
    };
    let read = match read_capped(&mut file) {
        Ok(read) => read,
        Err(_error) => {
            return (
                InspectionRead::Unreadable,
                AccessTimePreservation::Unsupported,
            );
        }
    };

    let preservation = if rustix::fs::futimens(&file, &timestamps).is_ok() {
        AccessTimePreservation::Preserved
    } else {
        AccessTimePreservation::NotPreserved
    };
    (read, preservation)
}

fn read_capped(file: &mut File) -> std::io::Result<InspectionRead> {
    let mut bytes = Vec::new();
    (&mut *file)
        .take(MAX_CACHE_ENTRY_BYTES.saturating_add(1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_CACHE_ENTRY_BYTES {
        return Ok(InspectionRead::TooLarge);
    }
    Ok(InspectionRead::Bytes(bytes))
}

fn timestamps_from_unix_metadata(metadata: &fs::Metadata) -> rustix::fs::Timestamps {
    rustix::fs::Timestamps {
        last_access: rustix::fs::Timespec {
            tv_sec: metadata.atime(),
            tv_nsec: metadata.atime_nsec() as _,
        },
        last_modification: rustix::fs::Timespec {
            tv_sec: metadata.mtime(),
            tv_nsec: metadata.mtime_nsec() as _,
        },
    }
}

pub(crate) fn thumbnail_timestamps(
    path: &Path,
    preservation: AccessTimePreservation,
) -> ThumbnailTimestamps {
    let (accessed_at, modified_at) = fs::symlink_metadata(path)
        .map_or((None, None), |metadata| timestamps_from_metadata(&metadata));
    ThumbnailTimestamps {
        accessed_at,
        modified_at,
        access_time_preserved_during_inspection: preservation,
    }
}

pub(crate) fn thumbnail_timestamps_from_metadata(
    metadata: &fs::Metadata,
    preservation: AccessTimePreservation,
) -> ThumbnailTimestamps {
    let (accessed_at, modified_at) = timestamps_from_metadata(metadata);
    ThumbnailTimestamps {
        accessed_at,
        modified_at,
        access_time_preserved_during_inspection: preservation,
    }
}

fn timestamps_from_metadata(metadata: &fs::Metadata) -> (Option<SystemTime>, Option<SystemTime>) {
    (metadata.accessed().ok(), metadata.modified().ok())
}

fn is_standard_thumbnail_filename(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".png") else {
        return false;
    };
    stem.len() == 32
        && stem
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[expect(
    clippy::useless_conversion,
    reason = "device and inode numbers are not u64 on every Unix target"
)]
fn remove_cache_entry_handle(handle: &CacheEntryHandle) -> Result<()> {
    let filename = handle
        .path
        .file_name()
        .ok_or_else(|| ThumbnailError::unsafe_removal("entry has no filename"))?;
    let filename_path = Path::new(filename);
    if filename_path.components().count() != 1
        || filename == OsStr::new(".")
        || filename == OsStr::new("..")
        || handle.path.parent() != Some(handle.cache_dir.as_path())
    {
        return Err(ThumbnailError::unsafe_removal(
            "entry is not a direct child of its cache directory",
        ));
    }

    let dir = rustix::fs::open(
        &handle.cache_dir,
        rustix::fs::OFlags::RDONLY
            | rustix::fs::OFlags::CLOEXEC
            | rustix::fs::OFlags::DIRECTORY
            | rustix::fs::OFlags::NOFOLLOW,
        rustix::fs::Mode::empty(),
    )
    .map_err(|source| {
        ThumbnailError::io(
            IoOperation::RemoveCacheEntry,
            Some(handle.cache_dir.clone()),
            std::io::Error::from(source),
        )
    })?;

    let stat = rustix::fs::statat(&dir, filename, rustix::fs::AtFlags::SYMLINK_NOFOLLOW).map_err(
        |source| {
            ThumbnailError::io(
                IoOperation::RemoveCacheEntry,
                Some(handle.path.clone()),
                std::io::Error::from(source),
            )
        },
    )?;
    let file_type = rustix::fs::FileType::from_raw_mode(stat.st_mode);
    if file_type.is_symlink() {
        return Err(ThumbnailError::unsafe_removal("entry is a symlink"));
    }
    if !file_type.is_file() {
        return Err(ThumbnailError::unsafe_removal(
            "entry is not a regular file",
        ));
    }
    if let Some(identity) = handle.identity {
        let unchanged = u64::try_from(stat.st_dev).is_ok_and(|device| device == identity.device)
            && u64::try_from(stat.st_ino).is_ok_and(|inode| inode == identity.inode);
        if !unchanged {
            return Err(ThumbnailError::unsafe_removal(
                "entry was replaced after inspection",
            ));
        }
    }

    rustix::fs::unlinkat(&dir, filename, rustix::fs::AtFlags::empty()).map_err(|source| {
        ThumbnailError::io(
            IoOperation::RemoveCacheEntry,
            Some(handle.path.clone()),
            std::io::Error::from(source),
        )
    })
}
