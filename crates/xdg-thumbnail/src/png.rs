// SPDX-License-Identifier: MPL-2.0
// SPDX-FileCopyrightText: 2026 KIM Hyunjae

use std::collections::BTreeMap;
use std::io::Cursor;

use crate::uri::validate_absolute_uri_identity;
use crate::{
    PersonalOriginalIdentity, ReadablePersonalOriginalIdentity, RenderedThumbnailProblem, Result,
    SharedOriginalMetadata, SharedRelativeOriginalUri, SharedRepositoryContext, ThumbnailError,
    ThumbnailSize, UnixMtimeSeconds,
};

const MAX_RENDERED_PIXELS: u64 = 16_777_216;
pub(crate) const MAX_RENDERED_DECODE_BYTES: usize = 256 * 1024 * 1024;

/// Upper bound on a cache entry buffered from disk.
///
/// The decoder refuses thumbnails whose decoded buffer exceeds [`MAX_RENDERED_DECODE_BYTES`], and a
/// valid thumbnail is far smaller than either bound, so an entry above this size is refused before
/// it is buffered.
pub(crate) const MAX_CACHE_ENTRY_BYTES: usize = MAX_RENDERED_DECODE_BYTES;

/// Explicit raw pixel format accepted by raw thumbnail install APIs.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum RawThumbnailPixelFormat {
    /// Three 8-bit channels per pixel in red, green, blue order.
    Rgb8,
    /// Four 8-bit channels per pixel in red, green, blue, alpha order.
    Rgba8,
}

impl RawThumbnailPixelFormat {
    const fn channels(self) -> usize {
        match self {
            Self::Rgb8 => 3,
            Self::Rgba8 => 4,
        }
    }
}

/// Validated pixel dimensions for a raw thumbnail image.
///
/// Construction rejects zero dimensions and pixel counts over the crate's rendered-image resource
/// limit, so every value of this type can be handed to a raw install API.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct RawImageDimensions {
    width: u32,
    height: u32,
}

impl RawImageDimensions {
    /// Creates dimensions from a non-zero width and height within the pixel limit.
    ///
    /// # Errors
    ///
    /// Returns an error when either dimension is zero or the pixel count exceeds the crate's
    /// rendered-image resource limit.
    pub fn new(width: u32, height: u32) -> Result<Self> {
        if width == 0 || height == 0 {
            return Err(ThumbnailError::unsupported_rendered_thumbnail(
                RenderedThumbnailProblem::InvalidInput,
                "raw thumbnail dimensions must be non-zero",
            ));
        }
        if u64::from(width) * u64::from(height) > MAX_RENDERED_PIXELS {
            return Err(ThumbnailError::unsupported_rendered_thumbnail(
                RenderedThumbnailProblem::ResourceLimit,
                "raw thumbnail resource limit exceeded",
            ));
        }
        Ok(Self { width, height })
    }

    /// Returns the width in pixels.
    #[must_use]
    pub const fn width(self) -> u32 {
        self.width
    }

    /// Returns the height in pixels.
    #[must_use]
    pub const fn height(self) -> u32 {
        self.height
    }
}

/// Borrowed raw rendered thumbnail pixels.
///
/// This type validates the caller-supplied dimensions, stride, format, and buffer length. Raw
/// thumbnail install APIs do not infer pixel format from byte length.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RawThumbnailImage<'a> {
    dimensions: RawImageDimensions,
    stride: usize,
    format: RawThumbnailPixelFormat,
    pixels: &'a [u8],
}

impl<'a> RawThumbnailImage<'a> {
    /// Creates a validated borrowed raw thumbnail image.
    ///
    /// # Errors
    ///
    /// Returns an error when the stride is smaller than one encoded row, the buffer is shorter
    /// than the dimensions and stride require, or required size arithmetic overflows.
    pub fn new(
        dimensions: RawImageDimensions,
        stride: usize,
        format: RawThumbnailPixelFormat,
        pixels: &'a [u8],
    ) -> Result<Self> {
        validate_raw_thumbnail_image(dimensions, stride, format, pixels)?;
        Ok(Self {
            dimensions,
            stride,
            format,
            pixels,
        })
    }

    /// Returns the validated pixel dimensions.
    #[must_use]
    pub const fn dimensions(&self) -> RawImageDimensions {
        self.dimensions
    }

    /// Returns the image width in pixels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.dimensions.width()
    }

    /// Returns the image height in pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.dimensions.height()
    }

    /// Returns the row stride in bytes.
    #[must_use]
    pub const fn stride(&self) -> usize {
        self.stride
    }

    /// Returns the explicit pixel format.
    #[must_use]
    pub const fn format(&self) -> RawThumbnailPixelFormat {
        self.format
    }

    /// Returns the validated pixel buffer.
    #[must_use]
    pub const fn pixels(&self) -> &'a [u8] {
        self.pixels
    }
}

/// Owned raw rendered thumbnail pixels.
#[derive(Debug, Eq, PartialEq)]
pub struct OwnedRawThumbnailImage {
    dimensions: RawImageDimensions,
    stride: usize,
    format: RawThumbnailPixelFormat,
    pixels: Vec<u8>,
}

impl OwnedRawThumbnailImage {
    /// Creates a validated owned raw thumbnail image.
    ///
    /// # Errors
    ///
    /// Returns an error when the stride is smaller than one encoded row, the buffer is shorter
    /// than the dimensions and stride require, or required size arithmetic overflows.
    pub fn new(
        dimensions: RawImageDimensions,
        stride: usize,
        format: RawThumbnailPixelFormat,
        pixels: Vec<u8>,
    ) -> Result<Self> {
        validate_raw_thumbnail_image(dimensions, stride, format, &pixels)?;
        Ok(Self {
            dimensions,
            stride,
            format,
            pixels,
        })
    }

    /// Borrows this owned image for raw install APIs.
    #[must_use]
    pub fn as_borrowed(&self) -> RawThumbnailImage<'_> {
        RawThumbnailImage {
            dimensions: self.dimensions,
            stride: self.stride,
            format: self.format,
            pixels: &self.pixels,
        }
    }

    /// Returns the validated pixel dimensions.
    #[must_use]
    pub const fn dimensions(&self) -> RawImageDimensions {
        self.dimensions
    }

    /// Returns the image width in pixels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.dimensions.width()
    }

    /// Returns the image height in pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.dimensions.height()
    }

    /// Returns the row stride in bytes.
    #[must_use]
    pub const fn stride(&self) -> usize {
        self.stride
    }

    /// Returns the explicit pixel format.
    #[must_use]
    pub const fn format(&self) -> RawThumbnailPixelFormat {
        self.format
    }

    /// Returns the validated pixel buffer.
    #[must_use]
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Splits this image into its validated owned parts.
    #[must_use]
    pub fn into_parts(self) -> OwnedRawThumbnailImageParts {
        OwnedRawThumbnailImageParts {
            dimensions: self.dimensions,
            stride: self.stride,
            format: self.format,
            pixels: self.pixels,
        }
    }
}

/// Owned parts of [`OwnedRawThumbnailImage`].
#[derive(Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct OwnedRawThumbnailImageParts {
    /// Validated pixel dimensions.
    pub dimensions: RawImageDimensions,
    /// Row stride in bytes.
    pub stride: usize,
    /// Explicit pixel format.
    pub format: RawThumbnailPixelFormat,
    /// Validated pixel buffer.
    pub pixels: Vec<u8>,
}

/// Policy-neutral problem found while validating or inspecting a cache entry.
///
/// This is a compact fact vocabulary for caller policy branching, not a detailed diagnostic
/// surface that carries expected and actual values for every failure class. Metadata problems carry
/// typed detail through [`ThumbnailMetadataProblem`]; future non-metadata detail should be exposed
/// separately instead of changing existing variant payloads.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum CacheEntryProblem {
    /// A standard thumbnail metadata key is missing, malformed, or does not match.
    Metadata(ThumbnailMetadataProblem),
    /// The cache entry itself could not be read well enough to validate.
    UnreadableEntry,
    /// The original cannot be verified in this validation context.
    UnverifiableOriginal,
    /// PNG structure could not be decoded.
    InvalidPngStructure,
    /// PNG encoding does not conform to the successful-thumbnail requirements.
    NonconformingPngFormat,
    /// PNG dimensions exceed the requested namespace.
    DimensionsExceedNamespace,
    /// PNG decoding would exceed configured resource limits.
    ResourceLimitExceeded,
    /// The cache directory entry is not a standard thumbnail filename.
    NonstandardFilename,
    /// The standard cache filename does not match the stored thumbnail URI identity.
    UriFilenameMismatch,
}

/// Standard thumbnail metadata key involved in a validation or inspection problem.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum ThumbnailMetadataKey {
    /// `Thumb::URI`.
    Uri,
    /// `Thumb::MTime`.
    Mtime,
    /// `Thumb::Size`.
    Size,
    /// `Thumb::Mimetype`.
    MimeType,
}

/// Kind of problem found for a standard thumbnail metadata key.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum ThumbnailMetadataProblemKind {
    /// Required metadata is missing for this validation context.
    MissingRequired,
    /// Present metadata has invalid syntax.
    InvalidSyntax,
    /// Metadata is well-formed but does not match the expected value.
    ValueMismatch,
}

/// Key-specific thumbnail metadata problem.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ThumbnailMetadataProblem {
    key: ThumbnailMetadataKey,
    kind: ThumbnailMetadataProblemKind,
}

impl ThumbnailMetadataProblem {
    /// Creates a metadata problem from its key and kind.
    #[must_use]
    pub const fn new(key: ThumbnailMetadataKey, kind: ThumbnailMetadataProblemKind) -> Self {
        Self { key, kind }
    }

    /// Returns the affected metadata key.
    #[must_use]
    pub const fn key(self) -> ThumbnailMetadataKey {
        self.key
    }

    /// Returns the metadata problem kind.
    #[must_use]
    pub const fn kind(self) -> ThumbnailMetadataProblemKind {
        self.kind
    }
}

/// Validation confidence and validity for a personal-cache entry.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum PersonalValidationOutcome {
    /// Required metadata and PNG constraints are fully verified.
    FullyVerified,
    /// The entry is invalid for the requested validation context.
    Invalid(Vec<CacheEntryProblem>),
}

/// Validation confidence and validity for a shared-repository entry.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum SharedValidationOutcome {
    /// Required metadata and PNG constraints are fully verified.
    FullyVerified,
    /// Shared thumbnail metadata is standard-allowed but incomplete.
    MetadataIncomplete,
    /// The entry is invalid for the requested validation context.
    Invalid(Vec<CacheEntryProblem>),
}

/// Freedesktop thumbnail PNG text metadata.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ThumbnailMetadata {
    values: BTreeMap<String, String>,
}

impl ThumbnailMetadata {
    /// Returns a raw metadata value by key.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    /// Iterates over raw metadata key/value pairs.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> + '_ {
        self.values
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
    }

    /// Returns `Thumb::URI` when present.
    #[must_use]
    pub fn thumb_uri(&self) -> Option<&str> {
        self.get("Thumb::URI")
    }

    /// Returns parsed `Thumb::MTime`, or `None` when it is missing or syntactically invalid.
    #[must_use]
    pub fn thumb_mtime_lossy(&self) -> Option<UnixMtimeSeconds> {
        self.try_thumb_mtime().ok().flatten()
    }

    /// Returns parsed `Thumb::MTime`, distinguishing missing metadata from invalid syntax.
    ///
    /// # Errors
    ///
    /// Returns an error when `Thumb::MTime` is present but not a non-negative whole Unix epoch
    /// second value.
    pub fn try_thumb_mtime(&self) -> Result<Option<UnixMtimeSeconds>> {
        self.get("Thumb::MTime").map(parse_thumb_mtime).transpose()
    }

    /// Returns parsed `Thumb::Size`, or `None` when it is missing or syntactically invalid.
    #[must_use]
    pub fn thumb_size_lossy(&self) -> Option<u64> {
        self.try_thumb_size().ok().flatten()
    }

    /// Returns parsed `Thumb::Size`, distinguishing missing metadata from invalid syntax.
    ///
    /// # Errors
    ///
    /// Returns an error when `Thumb::Size` is present but is not an unsigned integer.
    pub fn try_thumb_size(&self) -> Result<Option<u64>> {
        self.get("Thumb::Size").map(parse_thumb_size).transpose()
    }

    /// Returns `Thumb::Mimetype` when present.
    #[must_use]
    pub fn thumb_mime_type(&self) -> Option<&str> {
        self.get("Thumb::Mimetype")
    }
}

fn parse_thumb_mtime(value: &str) -> Result<UnixMtimeSeconds> {
    value
        .parse::<u64>()
        .map(UnixMtimeSeconds::new)
        .map_err(|_error| ThumbnailError::invalid_metadata("invalid Thumb::MTime"))
}

fn parse_thumb_size(value: &str) -> Result<u64> {
    value
        .parse::<u64>()
        .map_err(|_error| ThumbnailError::invalid_metadata("invalid Thumb::Size"))
}

/// PNG sample bit depth reported by [`ParsedThumbnailPng`].
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum ThumbnailPngBitDepth {
    /// 1-bit samples.
    One,
    /// 2-bit samples.
    Two,
    /// 4-bit samples.
    Four,
    /// 8-bit samples.
    Eight,
    /// 16-bit samples.
    Sixteen,
}

impl ThumbnailPngBitDepth {
    const fn from_png(value: png::BitDepth) -> Self {
        match value {
            png::BitDepth::One => Self::One,
            png::BitDepth::Two => Self::Two,
            png::BitDepth::Four => Self::Four,
            png::BitDepth::Eight => Self::Eight,
            png::BitDepth::Sixteen => Self::Sixteen,
        }
    }
}

/// PNG color type reported by [`ParsedThumbnailPng`].
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum ThumbnailPngColorType {
    /// Grayscale samples without alpha.
    Grayscale,
    /// RGB samples without alpha.
    Rgb,
    /// Indexed-color samples.
    Indexed,
    /// Grayscale samples with alpha.
    GrayscaleAlpha,
    /// RGBA samples.
    Rgba,
}

impl ThumbnailPngColorType {
    const fn from_png(value: png::ColorType) -> Self {
        match value {
            png::ColorType::Grayscale => Self::Grayscale,
            png::ColorType::Rgb => Self::Rgb,
            png::ColorType::Indexed => Self::Indexed,
            png::ColorType::GrayscaleAlpha => Self::GrayscaleAlpha,
            png::ColorType::Rgba => Self::Rgba,
        }
    }
}

/// Decoded facts from a thumbnail PNG.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParsedThumbnailPng {
    width: u32,
    height: u32,
    bit_depth: ThumbnailPngBitDepth,
    color_type: ThumbnailPngColorType,
    interlaced: bool,
    metadata: ThumbnailMetadata,
}

impl ParsedThumbnailPng {
    /// Decodes enough PNG data to enforce resource limits and collect Freedesktop text metadata.
    ///
    /// # Errors
    ///
    /// Returns an error when PNG decoding fails, text metadata cannot be decoded, or decoding would
    /// exceed the crate's pixel or output-buffer resource limits.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let decoder = png::Decoder::new(Cursor::new(bytes));
        let mut reader = decoder
            .read_info()
            .map_err(|err| ThumbnailError::png(err.to_string()))?;
        let Some(output_buffer_size) = reader.output_buffer_size() else {
            return Err(ThumbnailError::png(
                "png output buffer size is unavailable".to_owned(),
            ));
        };
        let info = reader.info();
        ensure_parsed_png_resource_limits(info.width, info.height, output_buffer_size)?;
        let mut buffer = vec![0; output_buffer_size];
        reader
            .next_frame(&mut buffer)
            .map_err(|err| ThumbnailError::png(err.to_string()))?;

        let info = reader.info();
        let mut values = BTreeMap::new();
        for chunk in &info.uncompressed_latin1_text {
            values.insert(chunk.keyword.clone(), chunk.text.clone());
        }
        for chunk in &info.compressed_latin1_text {
            let text = chunk
                .get_text()
                .map_err(|err| ThumbnailError::png(err.to_string()))?;
            values.insert(chunk.keyword.clone(), text);
        }
        for chunk in &info.utf8_text {
            let text = chunk
                .get_text()
                .map_err(|err| ThumbnailError::png(err.to_string()))?;
            values.insert(chunk.keyword.clone(), text);
        }

        Ok(Self {
            width: info.width,
            height: info.height,
            bit_depth: ThumbnailPngBitDepth::from_png(info.bit_depth),
            color_type: ThumbnailPngColorType::from_png(info.color_type),
            interlaced: info.interlaced,
            metadata: ThumbnailMetadata { values },
        })
    }

    /// Returns the image width in pixels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Returns the image height in pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// Returns the image bit depth.
    #[must_use]
    pub const fn bit_depth(&self) -> ThumbnailPngBitDepth {
        self.bit_depth
    }

    /// Returns the image color type.
    #[must_use]
    pub const fn color_type(&self) -> ThumbnailPngColorType {
        self.color_type
    }

    /// Returns whether the PNG is interlaced.
    #[must_use]
    pub const fn interlaced(&self) -> bool {
        self.interlaced
    }

    /// Returns parsed Freedesktop thumbnail metadata.
    #[must_use]
    pub const fn metadata(&self) -> &ThumbnailMetadata {
        &self.metadata
    }

    pub(crate) fn into_metadata(self) -> ThumbnailMetadata {
        self.metadata
    }

    /// Splits this parsed PNG into its decoded owned facts.
    #[must_use]
    pub fn into_parts(self) -> ParsedThumbnailPngParts {
        ParsedThumbnailPngParts {
            width: self.width,
            height: self.height,
            bit_depth: self.bit_depth,
            color_type: self.color_type,
            interlaced: self.interlaced,
            metadata: self.metadata,
        }
    }

    pub(crate) fn conformance_problems(&self, size: ThumbnailSize) -> Vec<CacheEntryProblem> {
        let mut problems = Vec::new();
        if self.bit_depth != ThumbnailPngBitDepth::Eight
            || self.interlaced
            || !matches!(
                self.color_type,
                ThumbnailPngColorType::Rgba | ThumbnailPngColorType::GrayscaleAlpha
            )
        {
            push_problem(&mut problems, CacheEntryProblem::NonconformingPngFormat);
        }
        if self.width > size.max_dimension() || self.height > size.max_dimension() {
            push_problem(&mut problems, CacheEntryProblem::DimensionsExceedNamespace);
        }
        problems
    }
}

/// Owned parts of [`ParsedThumbnailPng`].
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct ParsedThumbnailPngParts {
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
    /// PNG sample bit depth.
    pub bit_depth: ThumbnailPngBitDepth,
    /// PNG color type.
    pub color_type: ThumbnailPngColorType,
    /// Whether the PNG is interlaced.
    pub interlaced: bool,
    /// Parsed Freedesktop thumbnail metadata.
    pub metadata: ThumbnailMetadata,
}

fn ensure_parsed_png_resource_limits(
    width: u32,
    height: u32,
    output_buffer_size: usize,
) -> Result<()> {
    if png_exceeds_decode_limits(width, height, output_buffer_size) {
        return Err(ThumbnailError::resource_limit_exceeded(
            "PNG decode resource limit exceeded",
        ));
    }
    Ok(())
}

pub(crate) fn parse_thumbnail_for_validation(
    bytes: &[u8],
) -> std::result::Result<ParsedThumbnailPng, CacheEntryProblem> {
    match ParsedThumbnailPng::parse(bytes) {
        Ok(parsed) => Ok(parsed),
        Err(ThumbnailError::ResourceLimitExceeded { .. }) => {
            Err(CacheEntryProblem::ResourceLimitExceeded)
        }
        Err(_) => Err(CacheEntryProblem::InvalidPngStructure),
    }
}

pub(crate) fn validate_parsed_personal_thumbnail(
    parsed: &ParsedThumbnailPng,
    original: &PersonalOriginalIdentity,
    size: ThumbnailSize,
) -> PersonalValidationOutcome {
    let mut problems = parsed.conformance_problems(size);
    compare_personal_metadata(&mut problems, parsed.metadata(), original);

    if problems.is_empty() {
        PersonalValidationOutcome::FullyVerified
    } else {
        PersonalValidationOutcome::Invalid(problems)
    }
}

/// Validates a personal-cache successful thumbnail PNG against a readable original identity.
#[must_use]
pub fn validate_personal_thumbnail(
    bytes: &[u8],
    original: &ReadablePersonalOriginalIdentity,
    size: ThumbnailSize,
) -> PersonalValidationOutcome {
    validate_personal_thumbnail_identity(bytes, original.identity(), size)
}

pub(crate) fn validate_personal_thumbnail_identity(
    bytes: &[u8],
    original: &PersonalOriginalIdentity,
    size: ThumbnailSize,
) -> PersonalValidationOutcome {
    match parse_thumbnail_for_validation(bytes) {
        Ok(parsed) => validate_parsed_personal_thumbnail(&parsed, original, size),
        Err(problem) => PersonalValidationOutcome::Invalid(vec![problem]),
    }
}

/// Validates a personal-cache failure entry PNG against a readable original identity.
///
/// Failure entries carry the same required personal-cache metadata as successful thumbnails, but
/// they are not successful-thumbnail size entries and are not checked against size-class dimension
/// limits.
#[must_use]
pub fn validate_personal_failure_entry(
    bytes: &[u8],
    original: &ReadablePersonalOriginalIdentity,
) -> PersonalValidationOutcome {
    validate_personal_failure_entry_identity(bytes, original.identity())
}

pub(crate) fn validate_personal_failure_entry_identity(
    bytes: &[u8],
    original: &PersonalOriginalIdentity,
) -> PersonalValidationOutcome {
    let parsed = match parse_thumbnail_for_validation(bytes) {
        Ok(parsed) => parsed,
        Err(problem) => {
            return PersonalValidationOutcome::Invalid(vec![problem]);
        }
    };

    let mut problems = Vec::new();
    compare_personal_metadata(&mut problems, parsed.metadata(), original);

    if problems.is_empty() {
        PersonalValidationOutcome::FullyVerified
    } else {
        PersonalValidationOutcome::Invalid(problems)
    }
}

/// Validates a shared-repository successful thumbnail PNG against explicit shared context and
/// policy-neutral original metadata facts.
#[must_use]
pub fn validate_shared_thumbnail(
    bytes: &[u8],
    context: &SharedRepositoryContext,
    original: SharedOriginalMetadata,
    size: ThumbnailSize,
) -> SharedValidationOutcome {
    match parse_thumbnail_for_validation(bytes) {
        Ok(parsed) => validate_parsed_shared_thumbnail(&parsed, context, original, size),
        Err(problem) => SharedValidationOutcome::Invalid(vec![problem]),
    }
}

pub(crate) fn validate_parsed_shared_thumbnail(
    parsed: &ParsedThumbnailPng,
    context: &SharedRepositoryContext,
    original: SharedOriginalMetadata,
    size: ThumbnailSize,
) -> SharedValidationOutcome {
    let mut problems = parsed.conformance_problems(size);
    let mut incomplete = false;
    let metadata = parsed.metadata();

    match metadata.thumb_uri() {
        Some(uri) if uri == context.shared_uri().as_str() => {}
        Some(uri) if SharedRelativeOriginalUri::parse(uri).is_err() => {
            push_problem(
                &mut problems,
                metadata_problem(
                    ThumbnailMetadataKey::Uri,
                    ThumbnailMetadataProblemKind::InvalidSyntax,
                ),
            );
        }
        Some(_) => push_problem(
            &mut problems,
            metadata_problem(
                ThumbnailMetadataKey::Uri,
                ThumbnailMetadataProblemKind::ValueMismatch,
            ),
        ),
        None => incomplete = true,
    }

    match (metadata.try_thumb_mtime(), original.mtime()) {
        (Ok(Some(stored)), Some(expected)) if stored == expected => {}
        (Ok(Some(_)), Some(_)) => push_problem(
            &mut problems,
            metadata_problem(
                ThumbnailMetadataKey::Mtime,
                ThumbnailMetadataProblemKind::ValueMismatch,
            ),
        ),
        (Ok(Some(_)), None) => push_problem(&mut problems, CacheEntryProblem::UnverifiableOriginal),
        (Ok(None), _) => incomplete = true,
        (Err(_), _) => push_problem(
            &mut problems,
            metadata_problem(
                ThumbnailMetadataKey::Mtime,
                ThumbnailMetadataProblemKind::InvalidSyntax,
            ),
        ),
    }

    compare_optional_size(&mut problems, metadata, original.original_byte_size());

    if !problems.is_empty() {
        SharedValidationOutcome::Invalid(problems)
    } else if incomplete {
        SharedValidationOutcome::MetadataIncomplete
    } else {
        SharedValidationOutcome::FullyVerified
    }
}

fn compare_personal_metadata(
    problems: &mut Vec<CacheEntryProblem>,
    metadata: &ThumbnailMetadata,
    original: &PersonalOriginalIdentity,
) {
    match metadata.thumb_uri() {
        Some(uri) if uri == original.uri().as_str() => {}
        Some(uri) if validate_absolute_uri_identity(uri).is_err() => {
            push_problem(
                problems,
                metadata_problem(
                    ThumbnailMetadataKey::Uri,
                    ThumbnailMetadataProblemKind::InvalidSyntax,
                ),
            );
        }
        Some(_) => push_problem(
            problems,
            metadata_problem(
                ThumbnailMetadataKey::Uri,
                ThumbnailMetadataProblemKind::ValueMismatch,
            ),
        ),
        None => push_problem(
            problems,
            metadata_problem(
                ThumbnailMetadataKey::Uri,
                ThumbnailMetadataProblemKind::MissingRequired,
            ),
        ),
    }

    match metadata.try_thumb_mtime() {
        Ok(Some(mtime)) if mtime == original.mtime() => {}
        Ok(Some(_)) => push_problem(
            problems,
            metadata_problem(
                ThumbnailMetadataKey::Mtime,
                ThumbnailMetadataProblemKind::ValueMismatch,
            ),
        ),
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

    compare_optional_size(problems, metadata, original.original_byte_size());
}

fn compare_optional_size(
    problems: &mut Vec<CacheEntryProblem>,
    metadata: &ThumbnailMetadata,
    expected: Option<u64>,
) {
    match (metadata.try_thumb_size(), expected) {
        (Ok(Some(stored)), Some(expected)) if stored == expected => {}
        (Ok(Some(_)), Some(_)) => push_problem(
            problems,
            metadata_problem(
                ThumbnailMetadataKey::Size,
                ThumbnailMetadataProblemKind::ValueMismatch,
            ),
        ),
        (Ok(_), _) => {}
        (Err(_), _) => push_problem(
            problems,
            metadata_problem(
                ThumbnailMetadataKey::Size,
                ThumbnailMetadataProblemKind::InvalidSyntax,
            ),
        ),
    }
}

pub(crate) const fn metadata_problem(
    key: ThumbnailMetadataKey,
    kind: ThumbnailMetadataProblemKind,
) -> CacheEntryProblem {
    CacheEntryProblem::Metadata(ThumbnailMetadataProblem::new(key, kind))
}

pub(crate) fn push_problem(problems: &mut Vec<CacheEntryProblem>, problem: CacheEntryProblem) {
    if !problems.contains(&problem) {
        problems.push(problem);
    }
}

struct RgbaImage {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

pub(crate) struct DecodedThumbnailRgba8 {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) stride: usize,
    pub(crate) pixels: Vec<u8>,
}

fn into_decoded_rgba8(image: RgbaImage) -> Result<DecodedThumbnailRgba8> {
    let stride = rgba8_stride(image.width)?;
    Ok(DecodedThumbnailRgba8 {
        width: image.width,
        height: image.height,
        stride,
        pixels: image.pixels,
    })
}

fn rgba8_stride(width: u32) -> Result<usize> {
    usize::try_from(width)
        .ok()
        .and_then(|width| width.checked_mul(4))
        .ok_or_else(|| {
            ThumbnailError::resource_limit_exceeded("PNG decode resource limit exceeded")
        })
}

pub(crate) fn normalized_personal_thumbnail_png(
    rendered_png: &[u8],
    original: &PersonalOriginalIdentity,
    size: ThumbnailSize,
) -> Result<Vec<u8>> {
    let image = decode_rendered_png_to_rgba8(rendered_png)?;
    normalized_personal_thumbnail_rgba_png(image, original, size)
}

pub(crate) fn normalized_personal_thumbnail_raw_png(
    image: RawThumbnailImage<'_>,
    original: &PersonalOriginalIdentity,
    size: ThumbnailSize,
) -> Result<Vec<u8>> {
    let image = raw_thumbnail_to_rgba8(image)?;
    normalized_personal_thumbnail_rgba_png(image, original, size)
}

pub(crate) fn normalized_personal_thumbnail_from_cache_png(
    thumbnail_png: &[u8],
    original: &PersonalOriginalIdentity,
    size: ThumbnailSize,
) -> Result<Vec<u8>> {
    let image = decode_validated_thumbnail_png_to_rgba_image(thumbnail_png)?;
    normalized_personal_thumbnail_rgba_png(image, original, size)
}

pub(crate) fn downscaled_validated_thumbnail_png_to_rgba8(
    thumbnail_png: &[u8],
    size: ThumbnailSize,
) -> Result<DecodedThumbnailRgba8> {
    let image = decode_validated_thumbnail_png_to_rgba_image(thumbnail_png)?;
    into_decoded_rgba8(downscale_to_namespace(image, size)?)
}

fn normalized_personal_thumbnail_rgba_png(
    image: RgbaImage,
    original: &PersonalOriginalIdentity,
    size: ThumbnailSize,
) -> Result<Vec<u8>> {
    let image = downscale_to_namespace(image, size)?;
    let metadata = thumbnail_metadata_pairs(original);
    let png = encode_rgba_png(image.width, image.height, &image.pixels, metadata)?;
    match validate_personal_thumbnail_identity(&png, original, size) {
        PersonalValidationOutcome::FullyVerified => Ok(png),
        PersonalValidationOutcome::Invalid(problems) => {
            let (problem, reason) = rendered_validation_failure(problems.as_slice());
            Err(ThumbnailError::unsupported_rendered_thumbnail(
                problem, reason,
            ))
        }
    }
}

fn rendered_validation_failure(
    problems: &[CacheEntryProblem],
) -> (RenderedThumbnailProblem, &'static str) {
    if problems.contains(&CacheEntryProblem::ResourceLimitExceeded) {
        (
            RenderedThumbnailProblem::ResourceLimit,
            "resource limit exceeded",
        )
    } else if problems.contains(&CacheEntryProblem::DimensionsExceedNamespace) {
        (
            RenderedThumbnailProblem::InternalInvariant,
            "dimensions exceed namespace",
        )
    } else if problems.contains(&CacheEntryProblem::NonconformingPngFormat) {
        (
            RenderedThumbnailProblem::InternalInvariant,
            "nonconforming final PNG",
        )
    } else if problems.contains(&CacheEntryProblem::InvalidPngStructure) {
        (
            RenderedThumbnailProblem::InternalInvariant,
            "invalid final PNG structure",
        )
    } else {
        (
            RenderedThumbnailProblem::InternalInvariant,
            "metadata validation failed",
        )
    }
}

pub(crate) fn thumbnail_metadata_pairs(
    original: &PersonalOriginalIdentity,
) -> Vec<(String, String)> {
    let mut metadata = vec![
        ("Thumb::URI".to_owned(), original.uri().as_str().to_owned()),
        ("Thumb::MTime".to_owned(), original.mtime().to_string()),
    ];
    if let Some(original_byte_size) = original.original_byte_size() {
        metadata.push(("Thumb::Size".to_owned(), original_byte_size.to_string()));
    }
    if let Some(mime_type) = original.mime_type() {
        metadata.push(("Thumb::Mimetype".to_owned(), mime_type.to_owned()));
    }
    metadata
}

fn ensure_rendered_resource_limits(
    width: u32,
    height: u32,
    output_buffer_size: usize,
) -> Result<()> {
    if png_exceeds_decode_limits(width, height, output_buffer_size) {
        return Err(ThumbnailError::unsupported_rendered_thumbnail(
            RenderedThumbnailProblem::ResourceLimit,
            "rendered PNG resource limit exceeded",
        ));
    }
    Ok(())
}

fn png_exceeds_decode_limits(width: u32, height: u32, output_buffer_size: usize) -> bool {
    u64::from(width) * u64::from(height) > MAX_RENDERED_PIXELS
        || output_buffer_size > MAX_RENDERED_DECODE_BYTES
}

fn validate_raw_thumbnail_image(
    dimensions: RawImageDimensions,
    stride: usize,
    format: RawThumbnailPixelFormat,
    pixels: &[u8],
) -> Result<()> {
    let row_bytes = raw_row_bytes(dimensions.width(), format)?;
    if stride < row_bytes {
        return Err(ThumbnailError::unsupported_rendered_thumbnail(
            RenderedThumbnailProblem::InvalidInput,
            "raw thumbnail stride is too small",
        ));
    }

    let required_len = raw_required_buffer_len(dimensions.height(), stride, row_bytes)?;
    if pixels.len() < required_len {
        return Err(ThumbnailError::unsupported_rendered_thumbnail(
            RenderedThumbnailProblem::InvalidInput,
            "raw thumbnail buffer is too short",
        ));
    }

    Ok(())
}

fn raw_row_bytes(width: u32, format: RawThumbnailPixelFormat) -> Result<usize> {
    usize::try_from(width)
        .map_err(|_error| {
            ThumbnailError::unsupported_rendered_thumbnail(
                RenderedThumbnailProblem::ResourceLimit,
                "raw thumbnail width overflows usize",
            )
        })?
        .checked_mul(format.channels())
        .ok_or_else(|| {
            ThumbnailError::unsupported_rendered_thumbnail(
                RenderedThumbnailProblem::ResourceLimit,
                "raw thumbnail row length overflows usize",
            )
        })
}

fn raw_required_buffer_len(height: u32, stride: usize, row_bytes: usize) -> Result<usize> {
    let height = usize::try_from(height).map_err(|_error| {
        ThumbnailError::unsupported_rendered_thumbnail(
            RenderedThumbnailProblem::ResourceLimit,
            "raw thumbnail height overflows usize",
        )
    })?;
    stride
        .checked_mul(height.saturating_sub(1))
        .and_then(|bytes_before_last_row| bytes_before_last_row.checked_add(row_bytes))
        .ok_or_else(|| {
            ThumbnailError::unsupported_rendered_thumbnail(
                RenderedThumbnailProblem::ResourceLimit,
                "raw thumbnail buffer length overflows usize",
            )
        })
}

fn pixel_count_len(width: u32, height: u32) -> Result<usize> {
    let pixels = u64::from(width) * u64::from(height);
    usize::try_from(pixels).map_err(|_error| {
        ThumbnailError::unsupported_rendered_thumbnail(
            RenderedThumbnailProblem::ResourceLimit,
            "rendered PNG dimensions are too large",
        )
    })
}

fn rgba_buffer_len(width: u32, height: u32) -> Result<usize> {
    pixel_count_len(width, height)?
        .checked_mul(4)
        .ok_or_else(|| {
            ThumbnailError::unsupported_rendered_thumbnail(
                RenderedThumbnailProblem::ResourceLimit,
                "RGBA buffer length overflows usize",
            )
        })
}

fn validated_lookup_rgba_buffer_len(width: u32, height: u32) -> Result<usize> {
    let pixels = u64::from(width) * u64::from(height);
    let len = usize::try_from(pixels)
        .ok()
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| {
            ThumbnailError::resource_limit_exceeded("PNG decode resource limit exceeded")
        })?;
    if len > MAX_RENDERED_DECODE_BYTES {
        return Err(ThumbnailError::resource_limit_exceeded(
            "PNG decode resource limit exceeded",
        ));
    }
    Ok(len)
}

/// Expands tightly packed 8-bit RGB samples to RGBA8 with opaque alpha.
fn rgba8_from_rgb(samples: &[u8]) -> Result<Vec<u8>> {
    if !samples.chunks_exact(3).remainder().is_empty() {
        return Err(ThumbnailError::png(
            "decoded RGB buffer length does not match dimensions".to_owned(),
        ));
    }
    let mut out = Vec::with_capacity(samples.len() / 3 * 4);
    for pixel in samples.chunks_exact(3) {
        let Ok([red, green, blue]) = <[u8; 3]>::try_from(pixel) else {
            return Err(ThumbnailError::png(
                "decoded RGB buffer length does not match dimensions".to_owned(),
            ));
        };
        out.extend_from_slice(&[red, green, blue, 255]);
    }
    Ok(out)
}

/// Expands tightly packed 8-bit grayscale-alpha samples to RGBA8.
fn rgba8_from_gray_alpha(samples: &[u8]) -> Result<Vec<u8>> {
    if !samples.chunks_exact(2).remainder().is_empty() {
        return Err(ThumbnailError::png(
            "decoded grayscale-alpha buffer length does not match dimensions".to_owned(),
        ));
    }
    let mut out = Vec::with_capacity(samples.len() / 2 * 4);
    for pixel in samples.chunks_exact(2) {
        let Ok([gray, alpha]) = <[u8; 2]>::try_from(pixel) else {
            return Err(ThumbnailError::png(
                "decoded grayscale-alpha buffer length does not match dimensions".to_owned(),
            ));
        };
        out.extend_from_slice(&[gray, gray, gray, alpha]);
    }
    Ok(out)
}

/// Expands 8-bit grayscale samples to RGBA8 with opaque alpha.
fn rgba8_from_gray(samples: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 4);
    for &gray in samples {
        out.extend_from_slice(&[gray, gray, gray, 255]);
    }
    out
}

pub(crate) fn decode_validated_thumbnail_png_to_rgba8(
    bytes: &[u8],
) -> Result<DecodedThumbnailRgba8> {
    into_decoded_rgba8(decode_validated_thumbnail_png_to_rgba_image(bytes)?)
}

fn decode_validated_thumbnail_png_to_rgba_image(bytes: &[u8]) -> Result<RgbaImage> {
    let decoder = png::Decoder::new(Cursor::new(bytes));
    let mut reader = decoder
        .read_info()
        .map_err(|err| ThumbnailError::png(err.to_string()))?;
    let Some(output_buffer_size) = reader.output_buffer_size() else {
        return Err(ThumbnailError::png(
            "png output buffer size is unavailable".to_owned(),
        ));
    };
    let info = reader.info();
    ensure_parsed_png_resource_limits(info.width, info.height, output_buffer_size)?;
    let mut buffer = vec![0; output_buffer_size];
    let output = reader
        .next_frame(&mut buffer)
        .map_err(|err| ThumbnailError::png(err.to_string()))?;
    if output.bit_depth != png::BitDepth::Eight {
        return Err(ThumbnailError::png(
            "validated thumbnail did not decode to 8-bit samples".to_owned(),
        ));
    }

    let expected_len = validated_lookup_rgba_buffer_len(output.width, output.height)?;
    let frame = buffer.get(..output.buffer_size()).ok_or_else(|| {
        ThumbnailError::png("decoded buffer is shorter than the reported frame".to_owned())
    })?;
    let pixels = match output.color_type {
        png::ColorType::Rgba => {
            if frame.len() != expected_len {
                return Err(ThumbnailError::png(
                    "decoded RGBA buffer length does not match dimensions".to_owned(),
                ));
            }
            frame.to_vec()
        }
        png::ColorType::GrayscaleAlpha => {
            let expected_gray_alpha_len = expected_len / 2;
            if frame.len() != expected_gray_alpha_len {
                return Err(ThumbnailError::png(
                    "decoded grayscale-alpha buffer length does not match dimensions".to_owned(),
                ));
            }
            rgba8_from_gray_alpha(frame)?
        }
        png::ColorType::Grayscale | png::ColorType::Rgb | png::ColorType::Indexed => {
            return Err(ThumbnailError::png(
                "validated thumbnail color type is not RGBA or grayscale-alpha".to_owned(),
            ));
        }
    };

    Ok(RgbaImage {
        width: output.width,
        height: output.height,
        pixels,
    })
}

fn decode_rendered_png_to_rgba8(bytes: &[u8]) -> Result<RgbaImage> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(
        png::Transformations::EXPAND | png::Transformations::STRIP_16 | png::Transformations::ALPHA,
    );
    let mut reader = decoder
        .read_info()
        .map_err(|err| ThumbnailError::png(err.to_string()))?;
    let info = reader.info();
    if info.animation_control.is_some() {
        return Err(ThumbnailError::unsupported_rendered_thumbnail(
            RenderedThumbnailProblem::AnimatedInput,
            "animated PNG output is unsupported",
        ));
    }
    let Some(output_buffer_size) = reader.output_buffer_size() else {
        return Err(ThumbnailError::png(
            "png output buffer size is unavailable".to_owned(),
        ));
    };
    ensure_rendered_resource_limits(info.width, info.height, output_buffer_size)?;
    let mut buffer = vec![0; output_buffer_size];
    let output = reader
        .next_frame(&mut buffer)
        .map_err(|err| ThumbnailError::png(err.to_string()))?;
    let frame = buffer.get(..output.buffer_size()).ok_or_else(|| {
        ThumbnailError::png("decoded buffer is shorter than the reported frame".to_owned())
    })?;
    if output.bit_depth != png::BitDepth::Eight {
        return Err(ThumbnailError::unsupported_rendered_thumbnail(
            RenderedThumbnailProblem::UnsupportedFormat,
            "decoded PNG did not normalize to 8-bit samples",
        ));
    }

    let pixels = match output.color_type {
        png::ColorType::Rgba => {
            if frame.len() != rgba_buffer_len(output.width, output.height)? {
                return Err(ThumbnailError::png(
                    "decoded RGBA buffer length does not match dimensions".to_owned(),
                ));
            }
            frame.to_vec()
        }
        png::ColorType::Rgb => rgba8_from_rgb(frame)?,
        png::ColorType::GrayscaleAlpha => rgba8_from_gray_alpha(frame)?,
        png::ColorType::Grayscale | png::ColorType::Indexed => rgba8_from_gray(frame),
    };

    Ok(RgbaImage {
        width: output.width,
        height: output.height,
        pixels,
    })
}

fn raw_thumbnail_to_rgba8(image: RawThumbnailImage<'_>) -> Result<RgbaImage> {
    let dimensions = image.dimensions;
    let row_bytes = raw_row_bytes(dimensions.width(), image.format)?;
    let mut pixels = Vec::with_capacity(rgba_buffer_len(dimensions.width(), dimensions.height())?);
    for row_index in 0..dimensions.height() as usize {
        let start = row_index * image.stride;
        let end = start.checked_add(row_bytes).ok_or_else(|| {
            ThumbnailError::png("raw thumbnail row offset overflows usize".to_owned())
        })?;
        let row = image.pixels.get(start..end).ok_or_else(|| {
            ThumbnailError::png("raw thumbnail buffer is shorter than reported".to_owned())
        })?;
        match image.format {
            RawThumbnailPixelFormat::Rgb8 => pixels.extend_from_slice(&rgba8_from_rgb(row)?),
            RawThumbnailPixelFormat::Rgba8 => pixels.extend_from_slice(row),
        }
    }
    Ok(RgbaImage {
        width: dimensions.width(),
        height: dimensions.height(),
        pixels,
    })
}

fn downscale_to_namespace(image: RgbaImage, size: ThumbnailSize) -> Result<RgbaImage> {
    let max = size.max_dimension();
    if image.width <= max && image.height <= max {
        return Ok(image);
    }
    let (width, height) = constrain_dimensions(image.width, image.height, max);
    let mut source = Vec::with_capacity(pixel_count_len(image.width, image.height)?);
    for pixel in image.pixels.chunks_exact(4) {
        let Ok([red, green, blue, alpha]) = <[u8; 4]>::try_from(pixel) else {
            return Err(ThumbnailError::png(
                "RGBA buffer length does not match dimensions".to_owned(),
            ));
        };
        source.push(resize::px::RGBA::new(red, green, blue, alpha));
    }
    let mut dest = vec![resize::px::RGBA::new(0, 0, 0, 0); pixel_count_len(width, height)?];
    let mut resizer = resize::new(
        image.width as usize,
        image.height as usize,
        width as usize,
        height as usize,
        resize::Pixel::RGBA8P,
        resize::Type::Lanczos3,
    )
    .map_err(|_error| {
        ThumbnailError::unsupported_rendered_thumbnail(
            RenderedThumbnailProblem::InternalInvariant,
            "resize setup failed",
        )
    })?;
    resizer.resize(&source, &mut dest).map_err(|_error| {
        ThumbnailError::unsupported_rendered_thumbnail(
            RenderedThumbnailProblem::InternalInvariant,
            "resize failed",
        )
    })?;
    let mut pixels = Vec::with_capacity(dest.len() * 4);
    for pixel in dest {
        pixels.extend_from_slice(&[pixel.r, pixel.g, pixel.b, pixel.a]);
    }
    Ok(RgbaImage {
        width,
        height,
        pixels,
    })
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "the quotient is bounded by `max`, which is a u32"
)]
fn constrain_dimensions(width: u32, height: u32, max: u32) -> (u32, u32) {
    if width >= height {
        let scaled_height = (u64::from(height) * u64::from(max) / u64::from(width)).max(1) as u32;
        (max, scaled_height)
    } else {
        let scaled_width = (u64::from(width) * u64::from(max) / u64::from(height)).max(1) as u32;
        (scaled_width, max)
    }
}

pub(crate) fn encode_rgba_png(
    width: u32,
    height: u32,
    pixels: &[u8],
    metadata: Vec<(String, String)>,
) -> Result<Vec<u8>> {
    let expected_len = rgba_buffer_len(width, height)?;
    if pixels.len() != expected_len {
        return Err(ThumbnailError::unsupported_rendered_thumbnail(
            RenderedThumbnailProblem::InvalidInput,
            "RGBA buffer length does not match dimensions",
        ));
    }
    let mut output = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut output, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        for (key, value) in metadata {
            encoder
                .add_text_chunk(key, value)
                .map_err(|err| ThumbnailError::png(err.to_string()))?;
        }
        let mut writer = encoder
            .write_header()
            .map_err(|err| ThumbnailError::png(err.to_string()))?;
        writer
            .write_image_data(pixels)
            .map_err(|err| ThumbnailError::png(err.to_string()))?;
    }
    Ok(output)
}

pub(crate) fn validate_mime_type(mime_type: &str) -> Result<()> {
    if mime_type.is_empty()
        || !mime_type.is_ascii()
        || mime_type.bytes().any(|byte| byte.is_ascii_control())
        || !mime_type.contains('/')
    {
        return Err(ThumbnailError::invalid_metadata("invalid MIME type"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rendered_resource_limit_rejects_large_dimensions() {
        let error = ensure_rendered_resource_limits(4097, 4097, 4097 * 4097 * 4).unwrap_err();
        assert!(matches!(
            error,
            ThumbnailError::UnsupportedRenderedThumbnail {
                problem: RenderedThumbnailProblem::ResourceLimit,
                reason: "rendered PNG resource limit exceeded",
                ..
            }
        ));
    }

    #[test]
    fn rgba_buffer_len_rejects_overflow() {
        let error = rgba_buffer_len(u32::MAX, u32::MAX).unwrap_err();
        assert!(matches!(
            error,
            ThumbnailError::UnsupportedRenderedThumbnail {
                problem: RenderedThumbnailProblem::ResourceLimit,
                reason: "RGBA buffer length overflows usize",
                ..
            }
        ));
    }

    #[test]
    fn rendered_png_rejects_apng() {
        let mut output = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut output, 1, 1);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_animated(1, 0).unwrap();
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&[255, 0, 0, 255]).unwrap();
        }

        let Err(error) = decode_rendered_png_to_rgba8(&output) else {
            panic!("APNG rendered output was accepted");
        };
        assert!(matches!(
            error,
            ThumbnailError::UnsupportedRenderedThumbnail {
                problem: RenderedThumbnailProblem::AnimatedInput,
                reason: "animated PNG output is unsupported",
                ..
            }
        ));
    }
}
