#!/usr/bin/env -S just --justfile

set unstable
set fallback := false
set lazy

_:
    @just --list

[group('ci')]
format:
    treefmt

[group('ci')]
lint:
    prek validate-config prek.toml
    prek run --all-files
    prek run --all-files --hook-stage manual

[group('ci')]
ci: lint
    cargo nextest run --workspace --all-features --no-tests pass
    cargo audit
