// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 KIM Hyunjae

use base64::Engine;
use clap::{CommandFactory, Parser, ValueEnum, error::ErrorKind};
use serde::Serialize;
use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use xdg_thumbnail::{
    AccessTimePreservation, CacheEntryInspection, CacheEntryInspectionOutcome, CacheEntryProblem,
    CacheNamespace, IoOperation, NonstandardEntryPolicy, OriginalUriIdentity, PersonalCacheRoot,
    PersonalOriginalUri, PersonalValidationOutcome, ReadablePersonalOriginalIdentity,
    ThumbnailError, ThumbnailMetadataProblemKind, ThumbnailSize, validate_personal_failure_entry,
    validate_personal_thumbnail,
};

#[derive(Parser, Debug)]
#[command(version, about)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "clap maps each command-line flag to its own boolean field"
)]
struct Cli {
    #[arg(
        long,
        default_value = "30d",
        value_name = "DURATION",
        value_parser = parse_duration,
        help = "Age threshold for remote, virtual, and removable entries under the selected age basis."
    )]
    older_than: Duration,
    #[arg(
        long,
        help = "Apply deletion decisions. Without this option, prune only reports planned actions."
    )]
    delete: bool,
    #[arg(
        long,
        help = "Allow stale local thumbnails to become deletion candidates. Actual deletion still requires --delete."
    )]
    allow_stale_local_deletion: bool,
    #[arg(
        long,
        help = "Allow scanned failure entries to become deletion candidates. Requires --scope failures or --scope all. Actual deletion still requires --delete."
    )]
    allow_failure_deletion: bool,
    #[arg(
        long,
        value_enum,
        value_name = "SIZE",
        help = "Restrict successful thumbnail scan to one size namespace: normal, large, x-large, or xx-large. Defaults to all successful thumbnail size namespaces. Can be passed multiple times; duplicate values are ignored after their first occurrence."
    )]
    size: Vec<SizeArg>,
    #[arg(
        long,
        value_enum,
        value_name = "SCOPE",
        default_value_t = ScopeArg::Thumbnails,
        help = "Restrict scan scope: thumbnails, failures, or all."
    )]
    scope: ScopeArg,
    #[arg(
        long,
        help = "Include nonstandard filenames in reports as skipped entries."
    )]
    include_nonstandard_files: bool,
    #[arg(
        long,
        value_name = "PATH",
        help = "Add an absolute local path prefix that should use age-based cleanup. Can be passed multiple times."
    )]
    removable_prefix: Vec<PathBuf>,
    #[arg(long, help = "Do not treat /media as removable by default.")]
    ignore_media_prefix: bool,
    #[arg(
        long,
        value_enum,
        value_name = "BASIS",
        default_value_t = AgeBasisArg::AccessTime,
        help = "Timestamp basis for age-based cleanup: atime or mtime. mtime is more portable and more aggressive."
    )]
    age_basis: AgeBasisArg,
    #[arg(
        long,
        value_enum,
        value_name = "FORMAT",
        default_value_t = FormatArg::Human,
        help = "Output format: human or jsonl."
    )]
    format: FormatArg,
    #[arg(
        long,
        help = "Include kept entries and timestamp details in human output."
    )]
    verbose: bool,
    #[arg(
        long,
        value_enum,
        value_name = "SHELL",
        conflicts_with = "generate_manpage",
        help = "Generate a shell completion script to stdout and exit."
    )]
    generate_completion: Option<clap_complete::Shell>,
    #[arg(
        long,
        conflicts_with = "generate_completion",
        help = "Generate a man page to stdout and exit."
    )]
    generate_manpage: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
enum SizeArg {
    Normal,
    Large,
    #[value(name = "x-large")]
    XLarge,
    #[value(name = "xx-large")]
    XxLarge,
}

impl From<SizeArg> for ThumbnailSize {
    fn from(value: SizeArg) -> Self {
        match value {
            SizeArg::Normal => Self::Normal,
            SizeArg::Large => Self::Large,
            SizeArg::XLarge => Self::XLarge,
            SizeArg::XxLarge => Self::XxLarge,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
enum ScopeArg {
    Thumbnails,
    Failures,
    All,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
enum AgeBasisArg {
    #[value(name = "atime")]
    AccessTime,
    #[value(name = "mtime")]
    ModificationTime,
}

impl AgeBasisArg {
    const fn as_str(self) -> &'static str {
        match self {
            Self::AccessTime => "atime",
            Self::ModificationTime => "mtime",
        }
    }
}

impl Serialize for AgeBasisArg {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
enum FormatArg {
    Human,
    Jsonl,
}

#[derive(Default)]
struct Summary {
    scanned: u64,
    kept: u64,
    would_delete: u64,
    deleted: u64,
    skipped: u64,
    errors: u64,
    deletion_failed: bool,
    nonfatal_error: bool,
    timestamp_unavailable: u64,
    timestamp_unreliable: u64,
    timestamp_preservation_unavailable: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum UriClass {
    LocalStableFile,
    LocalRemovableOrPortal,
    Remote,
    ArchiveOrVirtual,
    Unknown,
}

impl UriClass {
    const fn as_str(self) -> &'static str {
        match self {
            Self::LocalStableFile => "local-stable-file",
            Self::LocalRemovableOrPortal => "local-removable-or-portal",
            Self::Remote => "remote",
            Self::ArchiveOrVirtual => "archive-or-virtual",
            Self::Unknown => "unknown",
        }
    }
}

impl Serialize for UriClass {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Decision {
    Keep,
    Delete,
    Stale,
    Skip,
}

impl Decision {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Keep => "keep",
            Self::Delete => "delete",
            Self::Stale => "stale",
            Self::Skip => "skip",
        }
    }
}

impl Serialize for Decision {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

#[derive(Serialize)]
struct EntryRecord {
    schema_version: u8,
    event: &'static str,
    thumbnail_path_display: String,
    thumbnail_path_bytes_b64: Option<String>,
    uri: Option<String>,
    namespace: String,
    classification: UriClass,
    decision: Decision,
    applied: bool,
    reason: Option<&'static str>,
    age_basis: AgeBasisArg,
    timestamp: Option<i64>,
    access_time_preservation: &'static str,
    error: Option<ErrorRecord>,
}

#[derive(Serialize)]
struct ErrorRecord {
    kind: &'static str,
    message: String,
}

#[derive(Serialize)]
struct SummaryRecord {
    schema_version: u8,
    event: &'static str,
    scanned: u64,
    kept: u64,
    would_delete: u64,
    deleted: u64,
    skipped: u64,
    errors: u64,
    age_basis: AgeBasisArg,
    timestamp_unavailable: u64,
    timestamp_unreliable: u64,
    timestamp_preservation_unavailable: u64,
}

/// Writes a diagnostic to stderr without panicking when stderr is closed.
fn write_diagnostic(message: &str) {
    drop(writeln!(std::io::stderr().lock(), "{message}"));
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            drop(error.print());
            return if matches!(
                error.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            ) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(2)
            };
        }
    };

    match emit_generated_artifact(&cli) {
        Ok(Some(code)) => return code,
        Ok(None) => {}
        Err(message) => {
            write_diagnostic(&message);
            return ExitCode::from(3);
        }
    }

    if let Err(message) = validate_removable_prefixes(&cli) {
        write_diagnostic(&message);
        return ExitCode::from(2);
    }
    if cli.allow_failure_deletion && matches!(cli.scope, ScopeArg::Thumbnails) {
        write_diagnostic("--allow-failure-deletion requires --scope failures or --scope all");
        return ExitCode::from(2);
    }
    if !cli.size.is_empty() && matches!(cli.scope, ScopeArg::Failures) {
        write_diagnostic("--size cannot be used with --scope failures");
        return ExitCode::from(2);
    }

    match run(&cli) {
        Ok(code) => ExitCode::from(code),
        Err(message) => {
            write_diagnostic(&message);
            ExitCode::from(3)
        }
    }
}

fn emit_generated_artifact(cli: &Cli) -> std::result::Result<Option<ExitCode>, String> {
    if let Some(shell) = cli.generate_completion {
        let mut command = Cli::command();
        let command_name = command.get_name().to_owned();
        let mut stdout = std::io::stdout().lock();
        clap_complete::generate(shell, &mut command, command_name, &mut stdout);
        return Ok(Some(ExitCode::SUCCESS));
    }

    if cli.generate_manpage {
        let mut stdout = std::io::stdout().lock();
        clap_mangen::Man::new(Cli::command())
            .render(&mut stdout)
            .map_err(|error| error.to_string())?;
        stdout.flush().map_err(|error| error.to_string())?;
        return Ok(Some(ExitCode::SUCCESS));
    }

    Ok(None)
}

fn validate_removable_prefixes(cli: &Cli) -> std::result::Result<(), String> {
    for prefix in &cli.removable_prefix {
        if !prefix.is_absolute() {
            return Err(format!(
                "--removable-prefix requires an absolute path: {}",
                prefix.display()
            ));
        }
    }
    Ok(())
}

fn run(cli: &Cli) -> std::result::Result<u8, String> {
    let root = PersonalCacheRoot::resolve_from_env().map_err(|error| error.to_string())?;
    let sizes = selected_sizes(&cli.size);
    let nonstandard_entry_policy = if cli.include_nonstandard_files {
        NonstandardEntryPolicy::Include
    } else {
        NonstandardEntryPolicy::Exclude
    };

    let mut entries = Vec::new();
    if matches!(cli.scope, ScopeArg::Thumbnails | ScopeArg::All) {
        entries.extend(
            root.inspect_thumbnails(&sizes, nonstandard_entry_policy)
                .map_err(|error| error.to_string())?,
        );
    }
    if matches!(cli.scope, ScopeArg::Failures | ScopeArg::All) {
        entries.extend(
            root.inspect_failure_entries(nonstandard_entry_policy)
                .map_err(|error| error.to_string())?,
        );
    }

    let classifier = Classifier::new(cli);
    let mut summary = Summary::default();
    let mut records = Vec::new();
    for entry in entries {
        let record = evaluate_entry(cli, &classifier, entry, &mut summary);
        records.push(record);
    }

    let mut stdout = std::io::stdout().lock();
    let written = match cli.format {
        FormatArg::Human => {
            write_human(&mut stdout, &records, &summary, cli.age_basis, cli.verbose)
        }
        FormatArg::Jsonl => write_jsonl(&mut stdout, &records, &summary, cli.age_basis),
    };
    drop(stdout);
    if let Err(error) = written {
        if error.kind() != std::io::ErrorKind::BrokenPipe {
            return Err(error.to_string());
        }
    }

    if summary.deletion_failed {
        Ok(1)
    } else if summary.nonfatal_error {
        Ok(4)
    } else {
        Ok(0)
    }
}

/// Shared facts needed to decide what to do with one inspected cache entry.
struct EntryContext<'a> {
    cli: &'a Cli,
    entry: &'a CacheEntryInspection,
    uri: Option<&'a PersonalOriginalUri>,
    classification: UriClass,
    timestamp: Option<SystemTime>,
}

/// Decision and diagnostic facts for one inspected cache entry.
struct Verdict {
    decision: Decision,
    reason: Option<&'static str>,
    error: Option<ErrorRecord>,
}

impl Verdict {
    const fn keep() -> Self {
        Self {
            decision: Decision::Keep,
            reason: None,
            error: None,
        }
    }

    const fn skip(reason: Option<&'static str>) -> Self {
        Self {
            decision: Decision::Skip,
            reason,
            error: None,
        }
    }

    const fn delete(reason: &'static str) -> Self {
        Self {
            decision: Decision::Delete,
            reason: Some(reason),
            error: None,
        }
    }

    const fn unverifiable(message: String) -> Self {
        Self {
            decision: Decision::Skip,
            reason: Some("original-unverifiable"),
            error: Some(ErrorRecord {
                kind: "original-unverifiable",
                message,
            }),
        }
    }

    const fn unreadable(message: String) -> Self {
        Self {
            decision: Decision::Skip,
            reason: Some("unreadable-entry"),
            error: Some(ErrorRecord {
                kind: "unreadable-entry",
                message,
            }),
        }
    }
}

fn selected_sizes(size_args: &[SizeArg]) -> Vec<ThumbnailSize> {
    if size_args.is_empty() {
        return ThumbnailSize::all().to_vec();
    }

    let mut seen = HashSet::new();
    let mut sizes = Vec::new();
    for size_arg in size_args {
        let size = ThumbnailSize::from(*size_arg);
        if seen.insert(size) {
            sizes.push(size);
        }
    }
    sizes
}

fn evaluate_entry(
    cli: &Cli,
    classifier: &Classifier,
    entry: CacheEntryInspection,
    summary: &mut Summary,
) -> EntryRecord {
    summary.scanned += 1;
    let thumbnail_path_display = entry.path().display().to_string();
    let thumbnail_path_bytes_b64 = Some(path_bytes_b64(entry.path()));
    let namespace = entry.namespace().to_string();
    let access_time_preservation =
        access_preservation_name(entry.timestamps().access_time_preserved_during_inspection());
    let uri = personal_uri(&entry).cloned();
    let uri_text = uri.as_ref().map(|uri| uri.as_str().to_owned());
    let classification = uri
        .as_ref()
        .map_or(UriClass::Unknown, |uri| classifier.classify(uri));
    let timestamp = selected_timestamp(&entry, cli.age_basis);
    let context = EntryContext {
        cli,
        entry: &entry,
        uri: uri.as_ref(),
        classification,
        timestamp,
    };

    let mut verdict = decide_entry(&context, summary);
    if is_failure_namespace(entry.namespace())
        && verdict.decision == Decision::Delete
        && !cli.allow_failure_deletion
    {
        verdict = Verdict::skip(Some("failure-deletion-not-enabled"));
    }

    let mut applied = false;
    let mut error = verdict.error;
    if verdict.decision == Decision::Delete {
        if cli.delete {
            match entry.into_handle().remove() {
                Ok(()) => {
                    applied = true;
                    summary.deleted += 1;
                }
                Err(remove_error) => {
                    summary.errors += 1;
                    summary.deletion_failed = true;
                    error = Some(ErrorRecord {
                        kind: "delete-failed",
                        message: remove_error.to_string(),
                    });
                }
            }
        } else {
            summary.would_delete += 1;
        }
    } else if verdict.decision == Decision::Skip {
        summary.skipped += 1;
    } else {
        summary.kept += 1;
    }

    EntryRecord {
        schema_version: 0,
        event: "entry",
        thumbnail_path_display,
        thumbnail_path_bytes_b64,
        uri: uri_text,
        namespace,
        classification,
        decision: verdict.decision,
        applied,
        reason: verdict.reason,
        age_basis: cli.age_basis,
        timestamp: timestamp.and_then(system_time_seconds),
        access_time_preservation,
        error,
    }
}

fn decide_entry(context: &EntryContext<'_>, summary: &mut Summary) -> Verdict {
    if let CacheEntryInspectionOutcome::Invalid(problems) = context.entry.outcome() {
        return decide_invalid(context, problems, summary);
    }
    match (context.uri, context.classification) {
        (Some(uri), UriClass::LocalStableFile) => evaluate_local_file(context, uri, summary),
        (
            Some(_),
            UriClass::Remote | UriClass::ArchiveOrVirtual | UriClass::LocalRemovableOrPortal,
        ) => evaluate_age_based(context, summary),
        _ => Verdict::skip(Some("original-unverifiable")),
    }
}

fn decide_invalid(
    context: &EntryContext<'_>,
    problems: &[CacheEntryProblem],
    summary: &mut Summary,
) -> Verdict {
    if problems.contains(&CacheEntryProblem::NonstandardFilename) {
        return Verdict::skip(Some("nonstandard-filename"));
    }
    if only_nonconforming(problems) {
        return match (context.uri, context.classification) {
            (Some(uri), UriClass::LocalStableFile) => evaluate_local_file(context, uri, summary),
            (
                Some(_),
                UriClass::Remote | UriClass::ArchiveOrVirtual | UriClass::LocalRemovableOrPortal,
            ) => evaluate_age_based(context, summary),
            _ => Verdict::skip(first_nonconforming_reason(problems)),
        };
    }
    if problems.contains(&CacheEntryProblem::InvalidPngStructure) {
        return Verdict::delete("invalid-png-structure");
    }
    if has_metadata_kind(problems, ThumbnailMetadataProblemKind::MissingRequired) {
        return Verdict::delete("missing-required-metadata");
    }
    if has_metadata_kind(problems, ThumbnailMetadataProblemKind::InvalidSyntax) {
        return Verdict::delete("invalid-metadata-syntax");
    }
    if problems.contains(&CacheEntryProblem::UriFilenameMismatch) {
        return Verdict::delete("uri-filename-mismatch");
    }
    if problems.contains(&CacheEntryProblem::NonconformingPngFormat) {
        return Verdict::skip(Some("nonconforming-format"));
    }
    if problems.contains(&CacheEntryProblem::DimensionsExceedNamespace) {
        return Verdict::skip(Some("nonconforming-dimensions"));
    }
    if problems.contains(&CacheEntryProblem::ResourceLimitExceeded) {
        return Verdict::skip(Some("resource-limit-exceeded"));
    }
    record_nonfatal_error(summary);
    Verdict::skip(Some("unreadable-entry"))
}

/// Mirrors the library's cache-entry buffer limit: prune re-reads an inspected entry to validate it
/// against the original and must not buffer more than the library would.
const MAX_CACHE_ENTRY_BYTES: usize = 256 * 1024 * 1024;

enum CacheEntryBytes {
    Bytes(Vec<u8>),
    TooLarge,
    Unreadable(std::io::Error),
}

fn read_cache_entry(path: &Path) -> CacheEntryBytes {
    // Open without following links or blocking on a FIFO, then re-check the opened file, so a
    // replacement between inspection and this read cannot hang or redirect the reader.
    let flags = rustix::fs::OFlags::RDONLY
        | rustix::fs::OFlags::CLOEXEC
        | rustix::fs::OFlags::NOFOLLOW
        | rustix::fs::OFlags::NONBLOCK;
    let fd = match rustix::fs::open(path, flags, rustix::fs::Mode::empty()) {
        Ok(fd) => fd,
        Err(error) => return CacheEntryBytes::Unreadable(std::io::Error::from(error)),
    };
    let stat = match rustix::fs::fstat(&fd) {
        Ok(stat) => stat,
        Err(error) => return CacheEntryBytes::Unreadable(std::io::Error::from(error)),
    };
    if !rustix::fs::FileType::from_raw_mode(stat.st_mode).is_file() {
        return CacheEntryBytes::Unreadable(std::io::Error::other("entry is not a regular file"));
    }
    if u64::try_from(stat.st_size).map_or(true, |size| size > MAX_CACHE_ENTRY_BYTES as u64) {
        return CacheEntryBytes::TooLarge;
    }
    let mut bytes = Vec::new();
    if let Err(error) = File::from(fd)
        .take(MAX_CACHE_ENTRY_BYTES.saturating_add(1) as u64)
        .read_to_end(&mut bytes)
    {
        return CacheEntryBytes::Unreadable(error);
    }
    if bytes.len() > MAX_CACHE_ENTRY_BYTES {
        return CacheEntryBytes::TooLarge;
    }
    CacheEntryBytes::Bytes(bytes)
}

fn evaluate_local_file(
    context: &EntryContext<'_>,
    uri: &PersonalOriginalUri,
    summary: &mut Summary,
) -> Verdict {
    let Some(path) = uri.to_local_path() else {
        return Verdict::skip(Some("original-unverifiable"));
    };
    let original = match ReadablePersonalOriginalIdentity::from_local_path(&path) {
        Ok(original) => original,
        Err(read_error) if is_missing_original_error(&read_error) => {
            return Verdict::delete("original-missing");
        }
        Err(read_error) => {
            record_nonfatal_error(summary);
            return Verdict::unverifiable(read_error.to_string());
        }
    };
    let bytes = match read_cache_entry(context.entry.path()) {
        CacheEntryBytes::Bytes(bytes) => bytes,
        CacheEntryBytes::TooLarge => return Verdict::skip(Some("resource-limit-exceeded")),
        CacheEntryBytes::Unreadable(read_error) => {
            record_nonfatal_error(summary);
            return Verdict::unreadable(read_error.to_string());
        }
    };
    let validation = successful_size(context.entry.namespace()).map_or_else(
        || validate_personal_failure_entry(&bytes, &original),
        |size| validate_personal_thumbnail(&bytes, &original, size),
    );
    match validation {
        PersonalValidationOutcome::FullyVerified => Verdict::keep(),
        PersonalValidationOutcome::Invalid(problems)
            if has_metadata_kind(&problems, ThumbnailMetadataProblemKind::ValueMismatch) =>
        {
            if context.cli.allow_stale_local_deletion {
                Verdict::delete("stale-local-metadata")
            } else {
                Verdict {
                    decision: Decision::Stale,
                    reason: Some("stale-local-metadata"),
                    error: None,
                }
            }
        }
        PersonalValidationOutcome::Invalid(problems)
            if has_metadata_kind(&problems, ThumbnailMetadataProblemKind::InvalidSyntax) =>
        {
            Verdict::delete("invalid-metadata-syntax")
        }
        PersonalValidationOutcome::Invalid(problems)
            if has_metadata_kind(&problems, ThumbnailMetadataProblemKind::MissingRequired) =>
        {
            Verdict::delete("missing-required-metadata")
        }
        PersonalValidationOutcome::Invalid(problems) if only_nonconforming(&problems) => {
            Verdict::skip(first_nonconforming_reason(&problems))
        }
        _ => Verdict::skip(Some("original-unverifiable")),
    }
}

fn evaluate_age_based(context: &EntryContext<'_>, summary: &mut Summary) -> Verdict {
    let cli = context.cli;
    if cli.age_basis == AgeBasisArg::AccessTime
        && context
            .entry
            .timestamps()
            .access_time_preserved_during_inspection()
            != AccessTimePreservation::Preserved
    {
        summary.timestamp_preservation_unavailable += 1;
        return Verdict::skip(Some("timestamp-preservation-unavailable"));
    }
    let Some(timestamp) = context.timestamp else {
        summary.timestamp_unavailable += 1;
        return Verdict::skip(Some("timestamp-unavailable"));
    };
    let older_than_threshold = SystemTime::now()
        .duration_since(timestamp)
        .is_ok_and(|age| age >= cli.older_than);
    if !older_than_threshold {
        return Verdict::keep();
    }
    let reason = match context.classification {
        UriClass::Remote => "remote-older-than-threshold",
        UriClass::ArchiveOrVirtual => "virtual-older-than-threshold",
        UriClass::LocalRemovableOrPortal => "removable-older-than-threshold",
        UriClass::LocalStableFile | UriClass::Unknown => "older-than-threshold",
    };
    Verdict::delete(reason)
}

fn has_metadata_kind(problems: &[CacheEntryProblem], kind: ThumbnailMetadataProblemKind) -> bool {
    problems.iter().any(|problem| {
        matches!(problem, CacheEntryProblem::Metadata(metadata) if metadata.kind() == kind)
    })
}

fn only_nonconforming(problems: &[CacheEntryProblem]) -> bool {
    !problems.is_empty()
        && problems.iter().all(|problem| {
            matches!(
                problem,
                CacheEntryProblem::NonconformingPngFormat
                    | CacheEntryProblem::DimensionsExceedNamespace
            )
        })
}

fn first_nonconforming_reason(problems: &[CacheEntryProblem]) -> Option<&'static str> {
    if problems.contains(&CacheEntryProblem::NonconformingPngFormat) {
        Some("nonconforming-format")
    } else if problems.contains(&CacheEntryProblem::DimensionsExceedNamespace) {
        Some("nonconforming-dimensions")
    } else {
        None
    }
}

const fn record_nonfatal_error(summary: &mut Summary) {
    summary.nonfatal_error = true;
    summary.errors += 1;
}

fn is_missing_original_error(error: &ThumbnailError) -> bool {
    match error {
        ThumbnailError::Io {
            operation: IoOperation::InspectOriginalFileType,
            ..
        } => true,
        ThumbnailError::Io { source, .. } => source.kind() == std::io::ErrorKind::NotFound,
        _ => false,
    }
}

fn write_human(
    out: &mut impl Write,
    records: &[EntryRecord],
    summary: &Summary,
    age_basis: AgeBasisArg,
    verbose: bool,
) -> std::io::Result<()> {
    for record in records {
        if record.decision == Decision::Keep && !verbose {
            continue;
        }
        let action = if record
            .error
            .as_ref()
            .is_some_and(|error| error.kind == "delete-failed")
        {
            "delete-failed"
        } else if record.decision == Decision::Delete && record.applied {
            "deleted"
        } else if record.decision == Decision::Delete {
            "would-delete"
        } else {
            record.decision.as_str()
        };
        let error = record.error.as_ref().map_or_else(
            || "none".to_owned(),
            |error| format!("{}:{}", error.kind, error.message),
        );
        if verbose {
            let timestamp = record
                .timestamp
                .map_or_else(|| "none".to_owned(), |timestamp| timestamp.to_string());
            writeln!(
                out,
                "{action} {} uri={} class={} decision={} applied={} reason={} basis={} timestamp={} access-time-preservation={} error={}",
                record.thumbnail_path_display,
                record.uri.as_deref().unwrap_or(""),
                record.classification.as_str(),
                record.decision.as_str(),
                record.applied,
                record.reason.unwrap_or("none"),
                record.age_basis.as_str(),
                timestamp,
                record.access_time_preservation,
                error
            )?;
        } else {
            writeln!(
                out,
                "{action} {} uri={} class={} decision={} applied={} reason={} basis={} error={}",
                record.thumbnail_path_display,
                record.uri.as_deref().unwrap_or(""),
                record.classification.as_str(),
                record.decision.as_str(),
                record.applied,
                record.reason.unwrap_or("none"),
                record.age_basis.as_str(),
                error
            )?;
        }
    }
    writeln!(
        out,
        "summary scanned={} kept={} would-delete={} deleted={} skipped={} errors={} basis={} timestamp-unavailable={} timestamp-unreliable={} timestamp-preservation-unavailable={}",
        summary.scanned,
        summary.kept,
        summary.would_delete,
        summary.deleted,
        summary.skipped,
        summary.errors,
        age_basis.as_str(),
        summary.timestamp_unavailable,
        summary.timestamp_unreliable,
        summary.timestamp_preservation_unavailable
    )?;
    if age_basis == AgeBasisArg::AccessTime
        && (summary.timestamp_unavailable > 0
            || summary.timestamp_unreliable > 0
            || summary.timestamp_preservation_unavailable > 0)
    {
        writeln!(
            out,
            "hint: mtime cleanup is more portable and more aggressive; for example: xdg-thumbnail-prune --older-than 30d --age-basis mtime"
        )?;
    }
    Ok(())
}

#[expect(
    clippy::expect_used,
    reason = "serializing a plain record struct cannot fail"
)]
fn write_jsonl(
    out: &mut impl Write,
    records: &[EntryRecord],
    summary: &Summary,
    age_basis: AgeBasisArg,
) -> std::io::Result<()> {
    for record in records {
        writeln!(
            out,
            "{}",
            serde_json::to_string(record).expect("serialize entry record")
        )?;
    }
    let summary_record = SummaryRecord {
        schema_version: 0,
        event: "summary",
        scanned: summary.scanned,
        kept: summary.kept,
        would_delete: summary.would_delete,
        deleted: summary.deleted,
        skipped: summary.skipped,
        errors: summary.errors,
        age_basis,
        timestamp_unavailable: summary.timestamp_unavailable,
        timestamp_unreliable: summary.timestamp_unreliable,
        timestamp_preservation_unavailable: summary.timestamp_preservation_unavailable,
    };
    writeln!(
        out,
        "{}",
        serde_json::to_string(&summary_record).expect("serialize summary record")
    )?;
    Ok(())
}

struct Classifier {
    removable_prefixes: Vec<PathBuf>,
}

/// URI schemes whose originals cannot be checked locally and age out by policy.
const REMOTE_SCHEMES: [&str; 6] = ["http", "https", "ftp", "sftp", "smb", "dav"];
/// KIO-style virtual or archive schemes that have no local original path.
const VIRTUAL_SCHEMES: [&str; 27] = [
    "zip",
    "tar",
    "trash",
    "recent",
    "recentlyused",
    "mtp",
    "krarc",
    "sevenz",
    "rar",
    "gdrive",
    "timeline",
    "tags",
    "applications",
    "desktop",
    "programs",
    "fonts",
    "remote",
    "network",
    "bluetooth",
    "camera",
    "audiocd",
    "obexftp",
    "thumbnail",
    "activities",
    "filenamesearch",
    "baloosearch",
    "zeroconf",
];

impl Classifier {
    fn new(cli: &Cli) -> Self {
        let mut removable_prefixes = cli.removable_prefix.clone();
        let uid = rustix::process::getuid().as_raw();
        removable_prefixes.extend([
            PathBuf::from(format!("/run/media/{uid}")),
            PathBuf::from(format!("/run/user/{uid}/doc")),
            PathBuf::from(format!("/run/user/{uid}/gvfs")),
            PathBuf::from(format!("/run/user/{uid}/kio-fuse")),
        ]);
        if !cli.ignore_media_prefix {
            removable_prefixes.push(PathBuf::from("/media"));
        }
        Self { removable_prefixes }
    }

    fn classify(&self, uri: &PersonalOriginalUri) -> UriClass {
        let scheme = uri
            .as_str()
            .split_once(':')
            .map_or("", |(scheme, _)| scheme);
        if scheme.eq_ignore_ascii_case("file") {
            let Some(path) = uri.to_local_path() else {
                return UriClass::Unknown;
            };
            if self
                .removable_prefixes
                .iter()
                .any(|prefix| path.starts_with(prefix))
            {
                UriClass::LocalRemovableOrPortal
            } else {
                UriClass::LocalStableFile
            }
        } else if REMOTE_SCHEMES
            .iter()
            .any(|candidate| scheme.eq_ignore_ascii_case(candidate))
        {
            UriClass::Remote
        } else if VIRTUAL_SCHEMES
            .iter()
            .any(|candidate| scheme.eq_ignore_ascii_case(candidate))
        {
            UriClass::ArchiveOrVirtual
        } else {
            UriClass::Unknown
        }
    }
}

const fn personal_uri(entry: &CacheEntryInspection) -> Option<&PersonalOriginalUri> {
    match entry.original_uri() {
        Some(OriginalUriIdentity::Personal(uri)) => Some(uri),
        _ => None,
    }
}

const fn successful_size(namespace: &CacheNamespace) -> Option<ThumbnailSize> {
    match namespace {
        CacheNamespace::Size(size) => Some(*size),
        _ => None,
    }
}

const fn is_failure_namespace(namespace: &CacheNamespace) -> bool {
    matches!(namespace, CacheNamespace::Failure(_))
}

const fn selected_timestamp(
    entry: &CacheEntryInspection,
    basis: AgeBasisArg,
) -> Option<SystemTime> {
    match basis {
        AgeBasisArg::AccessTime => entry.timestamps().accessed_at(),
        AgeBasisArg::ModificationTime => entry.timestamps().modified_at(),
    }
}

const fn access_preservation_name(value: AccessTimePreservation) -> &'static str {
    match value {
        AccessTimePreservation::Preserved => "preserved",
        AccessTimePreservation::NotPreserved => "not-preserved",
        AccessTimePreservation::NotNeeded => "not-needed",
        AccessTimePreservation::Unsupported => "unsupported",
        _ => "unknown",
    }
}

fn system_time_seconds(time: SystemTime) -> Option<i64> {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_secs()).ok())
}

fn path_bytes_b64(path: &Path) -> String {
    base64::engine::general_purpose::STANDARD_NO_PAD.encode(path.as_os_str().as_bytes())
}

fn parse_duration(input: &str) -> Result<Duration, String> {
    let Some((number, unit)) = input.split_at_checked(input.len().saturating_sub(1)) else {
        return Err("duration must be a positive integer followed by s, m, h, or d".to_owned());
    };
    let value = number.parse::<u64>().map_err(|_error| {
        "duration must be a positive integer followed by s, m, h, or d".to_owned()
    })?;
    if value == 0 {
        return Err("duration must be greater than zero".to_owned());
    }
    let multiplier = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 60 * 60,
        "d" => 24 * 60 * 60,
        _ => return Err("duration unit must be one of s, m, h, or d".to_owned()),
    };
    value
        .checked_mul(multiplier)
        .map(Duration::from_secs)
        .ok_or_else(|| "duration is too large".to_owned())
}
