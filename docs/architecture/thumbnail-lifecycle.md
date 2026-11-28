# Thumbnail Lifecycle

This document defines the intended data flow and enforcement points for reading, validating, inspecting, installing, and pruning thumbnails. Crate ownership is defined in `docs/architecture/crate-boundaries.md`; the externally visible library contract is specified in `docs/spec/library-api.md`.

## Lookup Flow

```mermaid
flowchart TD
    A[Original identity input] --> B[Accepted thumbnail URI identity]
    B --> C{Original readable?}
    C -- no --> L[Not display-valid]
    C -- yes --> D[MD5 filename]
    D --> E[Personal cache path]
    E --> F{Personal PNG exists?}
    F -- no --> S{Shared lookup enabled?}
    F -- yes --> H[Read PNG metadata]
    H --> I{Metadata valid for context?}
    I -- yes --> J[Return validated lookup result]
    I -- no --> S
    S -- yes --> T{Acceptable shared thumbnail?}
    T -- yes --> U[Return validated shared lookup result]
    T -- no --> N[Cache miss]
    S -- no --> N
```

The personal thumbnail repository has priority over shared thumbnail repositories. If a personal thumbnail exists but is outdated or corrupt and shared lookup is enabled, the caller should check the shared repository before reporting a cache miss. If caller policy chooses a shared entry, cleanup of the stale personal entry is a separate caller policy decision. Normal lookup must treat shared repositories as read-only; personal-cache writes happen only through the explicit write APIs for installation, materialization, and failure entries.

Shared thumbnail repositories are scoped to the directory that contains the original file. Shared lookup therefore requires a shared repository context, not only the personal-cache absolute URI: the context must identify the repository root, the direct child original filename, and the `./`-prefixed relative URI used for shared hashing and optional `Thumb::URI` comparison. Shared URI construction and rejection rules are specified in `docs/spec/uri-canonicalization.md`.

## Validation Model

The library owns metadata validation and must keep the personal and shared contexts separate, using the context-specific outcome types specified in `docs/spec/library-api.md`.

- Personal-cache validation must enforce the required `Thumb::URI` and `Thumb::MTime` identity and freshness checks before any entry is reported as display-valid. `Thumb::MTime` must be stored and compared as whole Unix epoch seconds.
- Shared-repository validation compares only the metadata that is present against the explicit shared repository context and must report incomplete freshness metadata as a distinct outcome, because shared repositories may use other freshness mechanisms. Whether such an entry is usable is caller policy, which shared lookup APIs must take as an explicit acceptance policy.
- Validation results carry confidence separately from validity. A fully verified personal result, a policy-neutral incomplete-metadata shared result, and an unchecked management-tool inspection result must never be reported as equivalent; inspection that did not read the original reports facts and is never display-valid.

Freshness comparison must test modification times for equality, not only whether the original is newer. A replacement file can have an older modification time than the thumbnail metadata, and that still means the thumbnail no longer represents the original.

## Generation And Install Boundary

Thumbnail source creation is outside the base library and prune CLI scope. The generate CLI or embedding application owns generation orchestration: it discovers or selects the renderer, runs or calls it, and decides whether generation should be attempted. The selected renderer or thumbnailer owns source-format decoding, source interpretation, source metadata handling such as Exif orientation, and source-aware aspect-ratio decisions for inputs such as PNG, WebP, documents, and video. The library may downscale already rendered PNG output to fit a cache namespace, but the generate CLI does not inspect the original source format to repair renderer mistakes.

Thumbnailer sandboxing is generate CLI execution policy; its ownership is defined in the Thumbnailer Sandbox section of `docs/architecture/crate-boundaries.md`.

The library owns the Freedesktop installation mechanics for personal-cache entries once a caller supplies a readability-confirmed original identity and already rendered thumbnail bytes: final PNG normalization and cache-size downscaling, metadata writing, private cache directory creation and validation, temporary files in the target directory, final file permissions, and atomic publication, as specified in the Generation Boundary section of `docs/spec/library-api.md`. The caller owns renderer temporary files, including external thumbnailer `%o` outputs, until rendered output is handed to the library through a supported input form. Source decoding, source metadata interpretation, animation frame selection, and repairing aspect-ratio mistakes remain outside the base library.

Shared-repository writes are outside the library and CLI responsibilities. Failure-entry writing is an explicit library primitive because it uses the same Freedesktop filename, metadata, permission, and atomic-install rules, but callers own the policy for when a failure should be recorded.

Application lookup must not use existing thumbnails when the original is not currently readable. Separate management-tool inspection may still parse thumbnail files and metadata without opening the original, but such inspection must report facts rather than validate the thumbnail for display.

## Lookup Result Surfaces

The library exposes cache reuse through layered result surfaces, specified in the Cache Lookup Surfaces section of `docs/spec/library-api.md`. The layers exist because each makes a different promise: a computed path is only the MD5-derived location for an accepted URI identity and namespace and never implies existence or validity; a validated path was verified at validation time but can be replaced before a caller reopens it; validated PNG bytes and decoded pixels are the exact content that passed validation and are the preferred display surfaces. Output selection must be explicit so that no surface can be mistaken for a stronger one.

Personal lookup requires caller-supplied readability and modification-time proof for the original before lookup, so an unverifiable original is rejected when the identity or request is constructed rather than reported as a lookup result. Shared lookup additionally reports an incomplete-metadata outcome because shared thumbnails may omit `Thumb::URI` or `Thumb::MTime`, and an unverifiable outcome because caller-supplied shared original facts are optional. Missing and invalid results let an application decide whether to render and install a new thumbnail. The library must never present an existing cache entry as display-valid without that proof.

## Personal Install Flow

```mermaid
flowchart TD
    A[Caller rendered thumbnail bytes] --> B{Readable original identity has URI and mtime?}
    B -- no --> C[Reject write]
    B -- yes --> D[Compute personal cache path]
    D --> E[Normalize and downscale PNG for namespace]
    E --> F[Write standard metadata]
    F --> G[Write temp file in target directory]
    G --> H[Set 0600 file permissions]
    H --> I[Atomic rename to final path]
    I --> J[Return installed path and optional final PNG bytes]
```

Applications that embed their own renderer should use this install flow instead of reimplementing the Freedesktop cache filename, metadata, permission, and atomic-save rules. The install path must not depend on whether the rendered input came from Qt image decoding, a Rust image decoder, a document renderer, a video frame extractor, or an external thumbnailer. When the caller requests PNG bytes output, the returned bytes represent the installed cache entry after downscaling, metadata writing, and normalization, not the renderer input.

## Pruning Model

The library owns cache entry discovery, policy-neutral inspection facts, and low-level cache path safety. The prune CLI owns user-facing cleanup policy, report vocabulary, and destructive intent. A pruning run therefore enumerates cache entries through the library, classifies and decides in the prune CLI, then requests deletion through a library cache entry handle only for entries that still pass containment checks and are not symlinks. The removal-safety rule for cache entry handles is defined in the Library Responsibilities section of `docs/architecture/crate-boundaries.md`.

Age-based cleanup policy belongs to the prune CLI, while the library reports timestamp facts and whether metadata inspection preserved access time. The age basis rules are specified in the Age Basis section of `docs/spec/cleanup-policy.md`.

## Failure Entries

The standard supports per-program-version failure entries under `thumbnails/fail/<program-version>/`. The library models these as failure namespaces, not as thumbnail sizes, and can locate, parse, inspect, and explicitly write them. Failure-entry writes require the caller to provide a validated direct directory namespace and a readability-confirmed original identity; the library must not decide when a failed render should suppress future attempts. Failure entries are PNG metadata carriers named with the same URI-derived filename procedure as successful thumbnails, and successful-thumbnail size validation does not apply to them. The failure-entry payload is specified in `docs/spec/library-api.md`.

Failure-entry scan scope and the deletion opt-in are prune CLI policy, specified in `docs/spec/prune-cli-behavior.md` and `docs/spec/cleanup-policy.md`.

Library failure iteration must treat only immediate real directories below `fail/` as program-version namespaces and must inspect only direct child files inside each namespace. It must skip symlinked namespace directories and nested directories so failure scanning cannot escape the intended cache shape.
