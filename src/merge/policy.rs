//! Opt-in merge, rendering and discovery policies for configuration loaders.

use std::path::{Path, PathBuf};

use toml::{Table, Value};

use crate::{Error, Result};

/// How an incoming value is combined with an existing value at a root key.
/// A type mismatch always replaces the existing value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MergePolicy {
    /// Recursively merge tables, append arrays and replace everything else.
    #[default]
    DeepRecursive,
    /// Append arrays; replace other values, including tables.
    AppendArray,
    /// Merge one level of a table, replacing each supplied member in full.
    ShallowTable,
    /// Replace an existing value in full.
    Replace,
}

impl MergePolicy {
    pub(super) fn merge(self, base: Option<Value>, overlay: Value) -> Value {
        match (self, base, overlay) {
            (Self::DeepRecursive, Some(Value::Table(mut b)), Value::Table(o)) => {
                super::deep_merge(&mut b, o);
                Value::Table(b)
            }
            (Self::ShallowTable, Some(Value::Table(mut b)), Value::Table(o)) => {
                b.extend(o);
                Value::Table(b)
            }
            (
                Self::DeepRecursive | Self::AppendArray,
                Some(Value::Array(mut b)),
                Value::Array(o),
            ) => {
                b.extend(o);
                Value::Array(b)
            }
            (_, _, v) => v,
        }
    }

    pub(super) fn merge_vars(self, base: &mut Table, overlay: Table) {
        match self {
            Self::DeepRecursive => super::deep_merge(base, overlay),
            Self::ShallowTable => base.extend(overlay),
            Self::Replace | Self::AppendArray => *base = overlay,
        }
    }
}

/// Visibility of variables between sibling includes in per-source rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VarsScope {
    /// Each source inherits the variables accumulated so far.
    #[default]
    Cumulative,
    /// Siblings inherit the same enclosing scope, not each other's contributions.
    /// Their parent sees all their merged contributions in declaration order.
    SiblingIsolated,
}

/// Rendering order and processing boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RenderMode {
    /// Render each whole TOML document individually, then merge the parsed tables.
    #[default]
    PerSource,
    /// Parse and merge TOML first, then render decoded string values against the
    /// final variable context. Raw `[vars]` is retained in the configuration;
    /// explicitly deferred string templates survive unchanged. Failed renders
    /// are retained only with `LoadOptions::preserve_unresolved(true)`.
    /// Document-level templates (e.g. statements generating table headers) are
    /// not supported in this mode: source documents must be valid TOML.
    MergeBeforeRender,
}

/// Which names in the config.toml / config.*.toml family to discover.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiscoveryMatch {
    #[default]
    BaseAndExtras,
    ExtrasOnly,
}

/// Ordering of matching entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiscoveryOrder {
    /// config.toml first, alphabetically sorted extras, config.local.toml last.
    #[default]
    BaseThenLocalLast,
    /// All matches sorted by filename, with no special rank for local overrides.
    Alphabetical,
}

/// Which matching filesystem entry types to return.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiscoveryFileType {
    /// Regular files, including symlinks whose targets are regular files.
    #[default]
    Files,
    /// Regular files only, without following symlinks.
    RegularFiles,
    /// All matching entries, including directories and dangling symlinks.
    /// This allows the loader to report them as per-source read errors.
    AnyEntry,
}

/// Whether directory enumeration errors abort discovery or are ignored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiscoveryErrors {
    #[default]
    Fail,
    Ignore,
}

/// Options for [`discover_config_files_with`]. Defaults match the original
/// config discovery behavior: only existing files, nonempty extra names and
/// local overrides last, with directory enumeration errors returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DiscoveryOptions {
    pub matching: DiscoveryMatch,
    /// Whether `config..toml` is a matching extra.
    pub allow_empty_extra: bool,
    pub order: DiscoveryOrder,
    pub file_type: DiscoveryFileType,
    pub errors: DiscoveryErrors,
}

/// Discover matching entries in one directory, with configurable matching,
/// order, file type filtering and error handling. Does not read source contents.
pub fn discover_config_files_with(
    dir: impl AsRef<Path>,
    options: &DiscoveryOptions,
) -> Result<Vec<PathBuf>> {
    let dir = dir.as_ref();
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) if options.errors == DiscoveryErrors::Ignore => return Ok(Vec::new()),
        Err(e) => {
            return Err(Error::Io(std::io::Error::new(
                e.kind(),
                format!("{}: {e}", dir.display()),
            )));
        }
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) if options.errors == DiscoveryErrors::Ignore => continue,
            Err(e) => return Err(e.into()),
        };
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let matched = if name == "config.toml" {
            options.matching == DiscoveryMatch::BaseAndExtras
        } else {
            name.strip_prefix("config.")
                .and_then(|n| n.strip_suffix(".toml"))
                .is_some_and(|n| options.allow_empty_extra || !n.is_empty())
        };
        if !matched {
            continue;
        }
        let include = match options.file_type {
            DiscoveryFileType::Files => path.is_file(),
            DiscoveryFileType::RegularFiles => match entry.file_type() {
                Ok(kind) => kind.is_file(),
                Err(_) if options.errors == DiscoveryErrors::Ignore => false,
                Err(e) => return Err(e.into()),
            },
            DiscoveryFileType::AnyEntry => true,
        };
        if include {
            files.push(path);
        }
    }
    match options.order {
        DiscoveryOrder::Alphabetical => files.sort(),
        DiscoveryOrder::BaseThenLocalLast => files.sort_by(|a, b| {
            let a = a.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let b = b.file_name().and_then(|n| n.to_str()).unwrap_or("");
            file_rank(a).cmp(&file_rank(b)).then_with(|| a.cmp(b))
        }),
    }
    Ok(files)
}

fn file_rank(name: &str) -> u8 {
    match name {
        "config.toml" => 0,
        "config.local.toml" => 2,
        _ => 1,
    }
}
