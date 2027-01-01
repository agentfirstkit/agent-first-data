//! Format detection and backend selection.

#[allow(unused_imports)]
use crate::document::{DocumentError, DocumentResult, Value};
use std::path::Path;

#[cfg(feature = "dotenv")]
pub mod dotenv;
#[cfg(any(feature = "toml", feature = "yaml", feature = "markdown"))]
pub mod frontmatter;
#[cfg(feature = "ini")]
pub mod ini;
// JSON is a core (non-optional) dependency of agent-first-data, so this
// backend always compiles — unlike toml/yaml/dotenv/ini below.
pub mod json;
pub mod jsonl;
mod table;
pub use table::TableFormat;
#[cfg(feature = "markdown")]
pub mod markdown;
#[cfg(feature = "plist")]
pub mod plist;
#[cfg(feature = "toml")]
pub mod toml;
#[cfg(feature = "yaml")]
pub mod yaml;

/// A value already in hand that `format` has no way to write. What its library
/// says of that is dropped: it can quote the value.
pub(super) fn unrepresentable(format: &str, operation: &str) -> DocumentError {
    DocumentError::unsupported(
        format,
        operation,
        "the value has no representation in this format",
    )
}

/// A format this build can actually read.
///
/// The optional backends gate their variants, not just their bodies: in a build
/// without `toml` there is no `Format::Toml` at all, so code naming a format it
/// did not enable fails to compile instead of returning a runtime refusal from
/// deep inside `load`. Detection still answers for those files — see
/// [`Format::unavailable`] — because a file's format is a fact about the file,
/// not about this build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Json,
    /// One JSON value per line, read as the array of its records. Read-only:
    /// a log is appended to by its writer, never edited in the middle. Detected
    /// from the `.jsonl` and `.ndjson` extensions.
    JsonLines,
    /// A header and string-valued rows. Cell edits and complete row changes
    /// preserve the header and all untouched source bytes.
    Table(TableFormat),
    #[cfg(feature = "toml")]
    Toml,
    #[cfg(feature = "yaml")]
    Yaml,
    #[cfg(feature = "dotenv")]
    Dotenv,
    #[cfg(feature = "ini")]
    Ini,
    /// A `+++`-fenced TOML frontmatter block; the Markdown body is frozen. Never
    /// auto-detected — selected only via `--input-format toml-frontmatter`.
    #[cfg(feature = "toml")]
    TomlFrontmatter,
    /// A `---`-fenced YAML frontmatter block; the Markdown body is frozen. Never
    /// auto-detected — selected only via `--input-format yaml-frontmatter`.
    #[cfg(feature = "yaml")]
    YamlFrontmatter,
    /// A CommonMark document read as a tree of heading sections (`preamble`,
    /// `h1`, `h1.0.h2`, …). Read-only, and never auto-detected — the same `.md`
    /// file is legitimately readable as frontmatter, and choosing between two
    /// valid readings is not something an extension can decide.
    #[cfg(feature = "markdown")]
    Markdown,
    /// An XML or binary property list. Read-only: afdata reads the value and
    /// never writes a plist back. Detected from the `.plist` extension.
    #[cfg(feature = "plist")]
    Plist,
}

impl Format {
    /// Stable human-readable label used in document results and diagnostics.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Json => "JSON",
            Self::JsonLines => "JSON Lines",
            Self::Table(format) => format.name(),
            #[cfg(feature = "toml")]
            Self::Toml => "TOML",
            #[cfg(feature = "yaml")]
            Self::Yaml => "YAML",
            #[cfg(feature = "dotenv")]
            Self::Dotenv => "dotenv",
            #[cfg(feature = "ini")]
            Self::Ini => "INI",
            #[cfg(feature = "toml")]
            Self::TomlFrontmatter => "TOML frontmatter",
            #[cfg(feature = "yaml")]
            Self::YamlFrontmatter => "YAML frontmatter",
            #[cfg(feature = "markdown")]
            Self::Markdown => "Markdown",
            #[cfg(feature = "plist")]
            Self::Plist => "plist",
        }
    }

    /// Whether the document editor must refuse changes to this format.
    ///
    /// JSON Lines, Markdown and plist are reader-only. A JSON Lines file is a
    /// record of what happened, written by appending; Markdown's parsed value
    /// is a flattened view of prose, so re-rendering a document from it would
    /// discard everything the flattening dropped; a plist value has no
    /// source-preserving XML writer behind it. Every mutating verb refuses up
    /// front rather than producing that file.
    #[must_use]
    pub const fn is_read_only(self) -> bool {
        match self {
            Self::JsonLines => true,
            #[cfg(feature = "markdown")]
            Self::Markdown => true,
            #[cfg(feature = "plist")]
            Self::Plist => true,
            _ => false,
        }
    }

    /// This format's own rule for resolving a **non-numeric** path segment
    /// against an array, or `None` when only a caller-declared identity can.
    ///
    /// A format earns a rule by owning the shape of its own value. Markdown's
    /// value is a tree afdata synthesized — every node carries `text` because
    /// this crate put it there — so `/h2/look` can be answered from the format
    /// alone. JSON, TOML, YAML, dotenv, and INI hand back whatever the file
    /// said; nothing in `/deps/foo` tells afdata which field of a `deps` element
    /// `foo` is supposed to match, and inventing one is the shape-guessing this
    /// crate exists to refuse. Those keep needing an explicit
    /// [`ArrayIdentity`](crate::document::ArrayIdentity).
    #[must_use]
    pub const fn heading_field(self) -> Option<&'static str> {
        match self {
            #[cfg(feature = "markdown")]
            Self::Markdown => Some("text"),
            _ => None,
        }
    }

    /// Every format this build compiles in.
    #[must_use]
    pub const fn compiled() -> &'static [Format] {
        &[
            Self::Json,
            #[cfg(feature = "toml")]
            Self::Toml,
            #[cfg(feature = "yaml")]
            Self::Yaml,
            #[cfg(feature = "dotenv")]
            Self::Dotenv,
            #[cfg(feature = "ini")]
            Self::Ini,
            #[cfg(feature = "toml")]
            Self::TomlFrontmatter,
            #[cfg(feature = "yaml")]
            Self::YamlFrontmatter,
            Self::JsonLines,
            Self::Table(TableFormat::Csv),
            Self::Table(TableFormat::Tsv),
            #[cfg(feature = "markdown")]
            Self::Markdown,
            #[cfg(feature = "plist")]
            Self::Plist,
        ]
    }

    /// Whether [`save`](Format::save) can write a new document. A read-only
    /// format cannot, and neither can frontmatter, which is only ever edited
    /// inside the file that holds it.
    #[must_use]
    pub const fn can_encode(self) -> bool {
        match self {
            #[cfg(feature = "toml")]
            Self::TomlFrontmatter => false,
            #[cfg(feature = "yaml")]
            Self::YamlFrontmatter => false,
            _ => !self.is_read_only(),
        }
    }

    /// Whether a document in this format must be an object at its root.
    #[must_use]
    pub const fn requires_object_root(self) -> bool {
        match self {
            #[cfg(feature = "toml")]
            Self::Toml => true,
            #[cfg(feature = "dotenv")]
            Self::Dotenv => true,
            #[cfg(feature = "ini")]
            Self::Ini => true,
            _ => false,
        }
    }

    /// Whether every value of the format is text, whatever it stands for. A
    /// check of such a document takes
    /// [`untyped_text_scalars`](crate::lint::LintOptions::untyped_text_scalars),
    /// so that `TIMEOUT_MS=5000` counts as a number.
    #[must_use]
    pub const fn is_untyped_text(self) -> bool {
        match self {
            Self::Table(_) => true,
            #[cfg(feature = "dotenv")]
            Self::Dotenv => true,
            #[cfg(feature = "ini")]
            Self::Ini => true,
            _ => false,
        }
    }

    /// The refusal every mutating operation answers with for a read-only
    /// format. One constructor so `save` and the document verbs cannot drift
    /// into giving two different reasons for the same fact.
    pub(crate) fn read_only_error(self, operation: &str) -> DocumentError {
        DocumentError::unsupported(
            self.cli_name(),
            operation,
            format!(
                "{} is a read-only format: afdata reads its structure and never writes it",
                self.name()
            ),
        )
    }

    /// Frontmatter has no whole-document re-render, and both frontmatter
    /// variants say so identically — one constructor so the two gated arms
    /// cannot drift into two different reasons for the same fact.
    #[cfg(any(feature = "toml", feature = "yaml"))]
    fn frontmatter_save_error(self) -> DocumentError {
        DocumentError::unsupported(
            self.cli_name(),
            "save",
            "frontmatter mode has no whole-document re-render; the Markdown body is not \
                     part of the parsed value — use source-preserving set/unset",
        )
    }

    /// Exact CLI token accepted by `--input-format` and emitted in result
    /// payloads. Unlike [`Self::name`], this is stable machine data rather than
    /// a display label.
    #[must_use]
    pub const fn cli_name(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::JsonLines => "jsonl",
            Self::Table(TableFormat::Csv) => "csv",
            Self::Table(TableFormat::Tsv) => "tsv",
            #[cfg(feature = "toml")]
            Self::Toml => "toml",
            #[cfg(feature = "yaml")]
            Self::Yaml => "yaml",
            #[cfg(feature = "dotenv")]
            Self::Dotenv => "dotenv",
            #[cfg(feature = "ini")]
            Self::Ini => "ini",
            #[cfg(feature = "toml")]
            Self::TomlFrontmatter => "toml-frontmatter",
            #[cfg(feature = "yaml")]
            Self::YamlFrontmatter => "yaml-frontmatter",
            #[cfg(feature = "markdown")]
            Self::Markdown => "markdown",
            #[cfg(feature = "plist")]
            Self::Plist => "plist",
        }
    }

    /// The format a caller named, when this build can read it.
    ///
    /// The inverse of [`Format::cli_name`], plus the spellings a person is
    /// likely to type for the same thing (`yml`, `env`, `ndjson`). `None` covers both an
    /// unknown name and a known one this build lacks a parser for — the caller
    /// says which, since only it knows whether that distinction is worth a
    /// different message.
    #[must_use]
    pub fn from_cli_name(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "json" => Some(Self::Json),
            "jsonl" | "ndjson" => Some(Self::JsonLines),
            "csv" => Some(Self::Table(TableFormat::Csv)),
            "tsv" => Some(Self::Table(TableFormat::Tsv)),
            #[cfg(feature = "toml")]
            "toml" => Some(Self::Toml),
            #[cfg(feature = "yaml")]
            "yaml" | "yml" => Some(Self::Yaml),
            #[cfg(feature = "dotenv")]
            "dotenv" | "env" => Some(Self::Dotenv),
            #[cfg(feature = "ini")]
            "ini" => Some(Self::Ini),
            #[cfg(feature = "toml")]
            "toml-frontmatter" => Some(Self::TomlFrontmatter),
            #[cfg(feature = "yaml")]
            "yaml-frontmatter" => Some(Self::YamlFrontmatter),
            #[cfg(feature = "markdown")]
            "markdown" => Some(Self::Markdown),
            #[cfg(feature = "plist")]
            "plist" => Some(Self::Plist),
            _ => None,
        }
    }

    /// Detect format from file extension, when this build can read it.
    pub fn detect(path: &Path) -> Option<Self> {
        match Self::extension_kind(path)? {
            #[cfg(feature = "dotenv")]
            "dotenv" => Some(Format::Dotenv),
            "json" => Some(Format::Json),
            "jsonl" => Some(Format::JsonLines),
            "csv" => Some(Format::Table(TableFormat::Csv)),
            "tsv" => Some(Format::Table(TableFormat::Tsv)),
            #[cfg(feature = "toml")]
            "toml" => Some(Format::Toml),
            #[cfg(feature = "yaml")]
            "yaml" => Some(Format::Yaml),
            #[cfg(feature = "ini")]
            "ini" => Some(Format::Ini),
            #[cfg(feature = "plist")]
            "plist" => Some(Format::Plist),
            _ => None,
        }
    }

    /// The format a path's extension names, or why there is none to use.
    ///
    /// A `.toml` file met by a build without the `toml` feature is a known
    /// format this build cannot read, and the error names the feature. Any
    /// other extension is [`DocumentError::FormatUnknown`]: the contents are
    /// never sampled for a guess, because one text can parse in several formats
    /// and mean something different in each.
    pub fn for_path(path: &Path) -> DocumentResult<Self> {
        Self::detect(path).ok_or_else(|| match Self::unavailable(path) {
            Some(feature) => DocumentError::unsupported(
                feature,
                "open",
                format!("requires Cargo feature `{feature}`"),
            ),
            None => DocumentError::FormatUnknown {
                path: path.display().to_string(),
            },
        })
    }

    /// The Cargo feature a path's format needs, when this build lacks it.
    ///
    /// `detect` answers `None` both for a file this crate has never heard of
    /// and for one it knows perfectly well but was not built to read. Only the
    /// second is worth a different message, and only this can tell them apart,
    /// so the caller reports the missing feature instead of calling a `.toml`
    /// file's format unknown.
    #[must_use]
    pub fn unavailable(path: &Path) -> Option<&'static str> {
        if Self::detect(path).is_some() {
            return None;
        }
        match Self::extension_kind(path)? {
            "dotenv" => Some("dotenv"),
            "toml" => Some("toml"),
            "yaml" => Some("yaml"),
            "ini" => Some("ini"),
            "plist" => Some("plist"),
            // JSON is a core dependency; there is no feature to be missing.
            _ => None,
        }
    }

    /// The format family a path's name implies, independent of this build.
    ///
    /// Always compiled, for exactly the reason the enum is not: which format a
    /// file is written in does not change with the features this binary chose.
    fn extension_kind(path: &Path) -> Option<&'static str> {
        let file_name = path.file_name().and_then(|name| name.to_str())?;
        let file_name_lower = file_name.to_lowercase();
        if file_name_lower == ".env"
            || file_name_lower.starts_with(".env.")
            || path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("env"))
        {
            return Some("dotenv");
        }

        match path
            .extension()
            .and_then(|ext| ext.to_str())?
            .to_lowercase()
            .as_str()
        {
            "json" => Some("json"),
            "jsonl" | "ndjson" => Some("jsonl"),
            "csv" => Some("csv"),
            "tsv" => Some("tsv"),
            "toml" => Some("toml"),
            "yaml" | "yml" => Some("yaml"),
            "ini" => Some("ini"),
            "plist" => Some("plist"),
            _ => None,
        }
    }

    /// Load a config file in the detected format.
    pub fn load(&self, source: &str) -> DocumentResult<Value> {
        self.load_with_columns(source, &mut Default::default())
            .map(|(value, _)| value)
    }

    pub(super) fn load_with_columns(
        &self,
        source: &str,
        #[cfg_attr(not(any(feature = "toml", feature = "plist")), allow(unused_variables))]
        types: &mut super::source::SourceTypes,
    ) -> DocumentResult<(Value, Option<Vec<String>>)> {
        let content = without_bom(source);
        let value = match self {
            Format::Json => json::load(content),
            Format::JsonLines => jsonl::load(content),
            Format::Table(format) => {
                let (columns, rows) = format.read(source)?;
                return Ok((Value::Array(rows), Some(columns)));
            }

            #[cfg(feature = "toml")]
            Format::Toml => toml::decode(content, types),

            #[cfg(feature = "yaml")]
            Format::Yaml => yaml::load(content),

            #[cfg(feature = "dotenv")]
            Format::Dotenv => dotenv::load(content),

            #[cfg(feature = "ini")]
            Format::Ini => ini::load(content),

            #[cfg(feature = "toml")]
            Format::TomlFrontmatter => {
                frontmatter::load(content, frontmatter::Delimiter::Plus, |body| {
                    toml::decode(body, types)
                })
            }

            #[cfg(feature = "yaml")]
            Format::YamlFrontmatter => {
                frontmatter::load(content, frontmatter::Delimiter::Dash, yaml::load)
            }

            #[cfg(feature = "markdown")]
            Format::Markdown => markdown::load(content),

            #[cfg(feature = "plist")]
            Format::Plist => plist::decode(content, types),
        }?;
        Ok((value, None))
    }

    /// Save a config in the target format.
    pub fn save(&self, value: &Value) -> DocumentResult<String> {
        match self {
            Format::Json => json::save(value),
            Format::Table(format) => format.save(value, None),

            #[cfg(feature = "toml")]
            Format::Toml => toml::save(value),

            #[cfg(feature = "yaml")]
            Format::Yaml => yaml::save(value),

            #[cfg(feature = "dotenv")]
            Format::Dotenv => dotenv::save(value),

            #[cfg(feature = "ini")]
            Format::Ini => ini::save(value),

            // Frontmatter has no whole-document re-render: the Markdown body is
            // frozen source, not part of the parsed value, so a fresh render
            // cannot reconstruct the file. Edits go through the source-preserving
            // set/unset seam (see `DocumentFile`), never here.
            #[cfg(feature = "toml")]
            Format::TomlFrontmatter => Err(self.frontmatter_save_error()),
            #[cfg(feature = "yaml")]
            Format::YamlFrontmatter => Err(self.frontmatter_save_error()),

            // These formats have no whole-document writer.
            Format::JsonLines => Err(self.read_only_error("save")),
            #[cfg(feature = "markdown")]
            Format::Markdown => Err(self.read_only_error("save")),
            #[cfg(feature = "plist")]
            Format::Plist => Err(self.read_only_error("save")),
        }
    }
}

// Every test here enumerates the whole format table, so the module says which
// build it is describing rather than each test repeating the condition. A
// narrowed build has fewer variants by design; the gate exercises the full one.
#[cfg(all(
    test,
    feature = "toml",
    feature = "yaml",
    feature = "dotenv",
    feature = "ini",
    feature = "markdown"
))]
mod tests {
    use super::{Format, TableFormat};
    use std::path::Path;

    #[test]
    fn format_names_are_stable() {
        let cases = [
            (Format::Json, "JSON"),
            (Format::JsonLines, "JSON Lines"),
            (Format::Table(TableFormat::Csv), "CSV"),
            (Format::Table(TableFormat::Tsv), "TSV"),
            (Format::Toml, "TOML"),
            (Format::Yaml, "YAML"),
            (Format::Dotenv, "dotenv"),
            (Format::Ini, "INI"),
            (Format::TomlFrontmatter, "TOML frontmatter"),
            (Format::YamlFrontmatter, "YAML frontmatter"),
            (Format::Markdown, "Markdown"),
        ];

        for (format, expected) in cases {
            assert_eq!(format.name(), expected);
        }

        let cli_names = [
            (Format::Json, "json"),
            (Format::JsonLines, "jsonl"),
            (Format::Table(TableFormat::Csv), "csv"),
            (Format::Table(TableFormat::Tsv), "tsv"),
            (Format::Toml, "toml"),
            (Format::Yaml, "yaml"),
            (Format::Dotenv, "dotenv"),
            (Format::Ini, "ini"),
            (Format::TomlFrontmatter, "toml-frontmatter"),
            (Format::YamlFrontmatter, "yaml-frontmatter"),
            (Format::Markdown, "markdown"),
        ];
        for (format, expected) in cli_names {
            assert_eq!(format.cli_name(), expected);
        }
    }

    #[test]
    fn tables_are_editable_but_logs_and_prose_are_read_only() {
        for format in [
            Format::Json,
            Format::Table(TableFormat::Csv),
            Format::Table(TableFormat::Tsv),
            Format::Toml,
            Format::Yaml,
            Format::Dotenv,
            Format::Ini,
            Format::TomlFrontmatter,
            Format::YamlFrontmatter,
        ] {
            let name = format.name();
            assert!(!format.is_read_only(), "{name} must stay writable");
        }
        assert!(Format::Markdown.is_read_only());
        assert!(Format::JsonLines.is_read_only());
        assert!(!Format::JsonLines.can_encode());
    }

    #[test]
    fn both_json_lines_extensions_name_one_format() {
        for path in ["events.jsonl", "events.NDJSON"] {
            assert_eq!(Format::detect(Path::new(path)), Some(Format::JsonLines));
        }
    }

    #[test]
    fn markdown_is_never_detected_from_an_extension() {
        // `.md` is genuinely ambiguous — the same file is readable as
        // frontmatter — so it resolves to no format and the caller must say
        // which reading it wants.
        assert_eq!(Format::detect(Path::new("README.md")), None);
        assert_eq!(Format::detect(Path::new("README.markdown")), None);
    }
}

/// The byte-order mark some editors put in front of UTF-8 text.
const BOM: char = '\u{feff}';

/// `source` without a leading byte-order mark. The mark says how the file is
/// encoded and is no part of the first value.
pub(super) fn without_bom(source: &str) -> &str {
    source.strip_prefix(BOM).unwrap_or(source)
}

/// Split `source`, without its byte-order mark, at its YAML front matter.
#[cfg(feature = "skill")]
pub(crate) fn yaml_frontmatter(source: &str) -> DocumentResult<frontmatter::Parts<'_>> {
    frontmatter::split(without_bom(source), frontmatter::Delimiter::Dash)
}

/// Edit `source`, keeping the byte-order mark it begins with.
pub(super) fn edit_text(
    format: Format,
    source: &str,
    edit: impl FnOnce(&str) -> DocumentResult<String>,
) -> DocumentResult<String> {
    // csv handles one BOM itself and reports absolute source offsets. A
    // second U+FEFF is part of the first column name and must survive.
    if matches!(format, Format::Table(_)) {
        return edit(source);
    }
    let text = without_bom(source);
    let mut output = edit(text)?;
    if text.len() < source.len() {
        output.insert(0, BOM);
    }
    Ok(output)
}

/// Split off the comments a file opens with, which are about the file and not
/// about its first entry: up to the last blank line before that entry, or all
/// of them when nothing follows. An edit leaves them where they are.
#[cfg(any(feature = "toml", feature = "ini"))]
fn split_header(source: &str) -> (&str, &str) {
    let mut end = 0;
    let mut header_end = 0;
    let mut commented = false;
    for line in source.split_inclusive('\n') {
        let text = line.trim();
        if !text.is_empty() && !text.starts_with(['#', ';']) {
            return source.split_at(header_end);
        }
        commented |= !text.is_empty();
        end += line.len();
        if text.is_empty() && commented {
            header_end = end;
        }
    }
    source.split_at(if commented { source.len() } else { 0 })
}

/// Edit what follows the [header](split_header) of `source`.
#[cfg(any(feature = "toml", feature = "ini"))]
fn edit_below_header(
    source: &str,
    edit: impl FnOnce(&str) -> DocumentResult<String>,
) -> DocumentResult<String> {
    let (header, body) = split_header(source);
    let edited = edit(body)?;
    let newline = newline_of(source);
    let gap = if header.is_empty() || header.ends_with('\n') || edited.is_empty() {
        ""
    } else {
        newline
    };
    Ok(format!("{header}{gap}{edited}"))
}

/// The line ending `source` uses.
#[cfg(any(feature = "toml", feature = "ini"))]
fn newline_of(source: &str) -> &'static str {
    if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}
