//! Collect a complete list before exposing any records. No shell glob expansion.
use super::{Command, FileError, build_error_event};
use crate::output::Publication;
use agent_first_data::cli::{
    ArgSpec, CliStop, Combination, CommandSpec, OutputSpec, ProcessEmitter, ResolvedInvocation,
};
use agent_first_data::{ErrorBuilder, json_error};
use std::fs;
use std::path::{Path, PathBuf};

pub(crate) const FILTERS: [&str; 10] = [
    "name",
    "suffix",
    "recursive",
    "exclude_dir",
    "max_depth",
    "min_bytes",
    "max_bytes",
    "modified_since",
    "modified_before",
    "permissions",
];

pub(super) fn spec(raw: &OutputSpec) -> CommandSpec {
    with_filters(
        CommandSpec::new(["file", "list"])
            .about("Sorted regular files including hidden names [JSON array]")
            .reference_note(
                "Paths include DIR as supplied. Links and special entries are skipped. \
             A scan error gives no list. An empty directory gives [] or zero bytes \
             with --to nul.",
            )
            .arg(
                ArgSpec::positional("path", 0, "DIR")
                    .nonempty()
                    .about("Directory to read"),
            )
            .arg(Publication::arg())
            .arg(Publication::replace())
            .arg(ArgSpec::flag("--relative").about("Relative to DIR, / separators"))
            .arg(crate::batch::count_arg("files"))
            .arg(crate::batch::min_count_arg("files"))
            .arg(
                ArgSpec::option("--to", "FORMAT")
                    .one_of(["json", "lines", "nul"])
                    .default("json")
                    .about("Path encoding"),
            ),
    )
    .combination(
        Combination::new("file-list")
            .action("file_list")
            .required(["path"])
            .optional(FILTERS)
            .optional([
                "to",
                "require_count",
                "min_count",
                "relative",
                "output_file",
                "replace",
            ])
            .output(raw.clone()),
    )
}

pub(crate) fn with_filters(cmd: CommandSpec) -> CommandSpec {
    cmd.arg(
        ArgSpec::option("--name", "NAME")
            .nonempty()
            .about("Exact case-sensitive filename"),
    )
    .arg(
        ArgSpec::option("--suffix", "TEXT")
            .nonempty()
            .about("Literal case-sensitive suffix"),
    )
    .arg(ArgSpec::flag("--recursive").about("Include subdirectories"))
    .arg(
        ArgSpec::option("--exclude-dir", "NAME")
            .nonempty()
            .repeatable()
            .about("Prune subdirectories with this exact name"),
    )
    .arg(
        ArgSpec::option("--max-depth", "N")
            .integer_in(1..=ArgSpec::MAX_INTEGER)
            .about("Maximum directory depth (1 for DIR only)"),
    )
    .arg(
        ArgSpec::option("--min-bytes", "N")
            .integer_in(0..=ArgSpec::MAX_INTEGER)
            .about("File size ≥ N"),
    )
    .arg(
        ArgSpec::option("--max-bytes", "N")
            .integer_in(0..=ArgSpec::MAX_INTEGER)
            .about("File size ≤ N"),
    )
    .arg(ArgSpec::option("--modified-since", "RFC3339").about("Inclusive"))
    .arg(ArgSpec::option("--modified-before", "RFC3339").about("Exclusive"))
    .arg(ArgSpec::option("--permissions", "OCTAL").about("Exact Unix mode"))
}

pub(crate) struct Directory {
    pub(crate) root: PathBuf,
    name: Option<String>,
    suffix: Option<String>,
    recursive: bool,
    exclude_dirs: Vec<String>,
    max_depth: Option<usize>,
    min: u64,
    max: u64,
    since: Option<jiff::Timestamp>,
    before: Option<jiff::Timestamp>,
    #[cfg(unix)]
    permissions: Option<u32>,
}

pub(crate) struct Listing {
    directory: Directory,
    relative: bool,
    count: Option<usize>,
    min_count: Option<usize>,
    format: String,
    output: Publication,
}

pub(super) fn bind(args: &ResolvedInvocation) -> Result<Command, CliStop> {
    Ok(Command::ListFiles(Listing {
        directory: Directory::bind(args, "path")?,
        relative: args.flag("relative")?,
        count: args.optional_integer("require_count")?,
        min_count: args.optional_integer("min_count")?,
        format: args.text("to")?.into(),
        output: Publication::bind(args)?,
    }))
}

fn scan_error(path: &Path, source: std::io::Error) -> FileError {
    FileError::Io {
        action: "list",
        path: path.to_owned(),
        source,
    }
}

pub(crate) fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // A junction is also a reparse point, but not a symlink.
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

impl Directory {
    pub(crate) fn bind(args: &ResolvedInvocation, id: &str) -> Result<Self, CliStop> {
        let min = args.optional_integer("min_bytes")?.unwrap_or(0);
        let max = args.optional_integer("max_bytes")?.unwrap_or(u64::MAX);
        if min > max {
            return Err(CliStop::invalid_argument(
                "Empty file size range",
                "Use --min-bytes ≤ --max-bytes",
            ));
        }
        let time = |key| {
            args.optional_text(key)?
                .map(|s| {
                    s.parse::<jiff::Timestamp>().map_err(|_| {
                        CliStop::invalid_argument(
                            "Invalid modification time",
                            "Supply an RFC 3339 timestamp with its UTC offset",
                        )
                    })
                })
                .transpose()
        };
        let since = time("modified_since")?;
        let before = time("modified_before")?;
        if since.zip(before).is_some_and(|(a, b)| a >= b) {
            return Err(CliStop::invalid_argument(
                "Empty time range",
                "Use --modified-since earlier than --modified-before",
            ));
        }
        #[cfg(unix)]
        let permissions = args
            .optional_text("permissions")?
            .map(|s| {
                if (3..=4).contains(&s.len())
                    && s.bytes().all(|b| matches!(b, b'0'..=b'7'))
                    && let Ok(mode) = u32::from_str_radix(s, 8)
                {
                    return Ok(mode);
                }
                Err(CliStop::invalid_argument(
                    "Invalid Unix mode",
                    "Supply three or four octal digits",
                ))
            })
            .transpose()?;
        #[cfg(not(unix))]
        if args.optional_text("permissions")?.is_some() {
            return Err(CliStop::invalid_argument(
                "Unix permissions unavailable",
                "Remove --permissions on this platform",
            ));
        }
        Ok(Self {
            min,
            max,
            since,
            before,
            #[cfg(unix)]
            permissions,
            root: args.text(id)?.into(),
            name: crate::arguments::optional_string(args, "name")?,
            suffix: crate::arguments::optional_string(args, "suffix")?,
            recursive: args.flag("recursive")?,
            exclude_dirs: args
                .texts("exclude_dir")?
                .into_iter()
                .map(str::to_owned)
                .collect(),
            max_depth: args.optional_integer("max_depth")?,
        })
    }

    fn accepts(&self, meta: &fs::Metadata) -> std::io::Result<bool> {
        if !(self.min..=self.max).contains(&meta.len()) {
            return Ok(false);
        }
        #[cfg(unix)]
        if let Some(mode) = self.permissions {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o7777 != mode {
                return Ok(false);
            }
        }
        if self.since.is_some() || self.before.is_some() {
            let time =
                jiff::Timestamp::try_from(meta.modified()?).map_err(std::io::Error::other)?;
            return Ok(self.since.is_none_or(|t| time >= t) && self.before.is_none_or(|t| time < t));
        }
        Ok(true)
    }

    fn matches(&self, path: &Path) -> bool {
        path.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| {
                self.name.as_deref().is_none_or(|n| n == name)
                    && self.suffix.as_deref().is_none_or(|s| name.ends_with(s))
            })
    }

    pub(crate) fn protect(
        &self,
        output: &Publication,
    ) -> Result<(), crate::document::CommandError> {
        use crate::document::CommandError;
        let Publication::File(path, _) = output else {
            return Ok(());
        };
        let path = path.as_path();
        if !self.matches(path) {
            return Ok(());
        }
        let resolve =
            |e: std::io::Error| CommandError::runtime("file_resolution_failed", e.to_string());
        let root = self.root.canonicalize().map_err(resolve)?;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
            .canonicalize()
            .map_err(resolve)?;
        if root == parent || (self.recursive && parent.starts_with(root)) {
            return Err(CommandError::runtime(
                "output_is_input",
                "Result belongs to the scanned input set",
            )
            .field("file", path.display().to_string())
            .hint("Write outside the selection or narrow the input set"));
        }
        Ok(())
    }

    pub(crate) fn protect_destination(
        &self,
        destination: &Path,
    ) -> Result<(), crate::document::CommandError> {
        let resolve = |e: std::io::Error| {
            crate::document::CommandError::runtime("file_resolution_failed", e.to_string())
        };
        let root = self.root.canonicalize().map_err(resolve)?;
        let destination = destination.canonicalize().map_err(resolve)?;
        if root == destination || (self.recursive && destination.starts_with(root)) {
            return Err(crate::document::CommandError::runtime(
                "output_is_input",
                "Copy destination is within the scan",
            ));
        }
        Ok(())
    }
    fn is_excluded_dir(&self, path: &Path) -> bool {
        path.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| self.exclude_dirs.iter().any(|excluded| excluded == name))
    }

    pub(crate) fn scan(&self) -> Result<Vec<PathBuf>, FileError> {
        let mut pending = vec![(self.root.clone(), 1usize)];
        let mut files = Vec::new();
        while let Some((dir, depth)) = pending.pop() {
            let meta = fs::symlink_metadata(&dir).map_err(|e| scan_error(&dir, e))?;
            if is_link(&meta) || !meta.is_dir() {
                return Err(scan_error(&dir, std::io::ErrorKind::NotADirectory.into()));
            }
            for entry in fs::read_dir(&dir).map_err(|e| scan_error(&dir, e))? {
                let path = entry.map_err(|e| scan_error(&dir, e))?.path();
                let meta = fs::symlink_metadata(&path).map_err(|e| scan_error(&path, e))?;
                if is_link(&meta) {
                    continue;
                }
                if meta.is_dir() && self.recursive {
                    if self.max_depth.is_none_or(|limit| depth < limit)
                        && !self.is_excluded_dir(&path)
                    {
                        pending.push((path, depth + 1));
                    }
                } else if meta.is_file() {
                    path.to_str().ok_or_else(|| {
                        scan_error(
                            &path,
                            std::io::Error::new(
                                std::io::ErrorKind::InvalidData,
                                "file path is not UTF-8",
                            ),
                        )
                    })?;
                    if self.matches(&path)
                        && self.accepts(&meta).map_err(|e| scan_error(&path, e))?
                    {
                        files.push(path);
                    }
                }
            }
        }
        files.sort_unstable_by(|a, b| a.as_os_str().cmp(b.as_os_str()));
        Ok(files)
    }
}

impl Listing {
    fn names(&self, paths: Vec<PathBuf>) -> Result<Vec<String>, FileError> {
        let mut files = Vec::new();
        for path in paths {
            let name = if self.relative {
                let rel = path
                    .strip_prefix(&self.directory.root)
                    .map_err(|e| scan_error(&path, std::io::Error::other(e)))?;
                rel.to_string_lossy()
                    .replace(std::path::MAIN_SEPARATOR, "/")
            } else {
                path.to_string_lossy().into_owned()
            };
            files.push(name);
        }
        if self.relative {
            files.sort_unstable();
        }
        Ok(files)
    }
    pub(crate) fn run(self, emitter: &mut ProcessEmitter) -> u8 {
        let paths = match self.directory.scan() {
            Ok(paths) => paths,
            Err(error) => return emitter.finish(build_error_event(ErrorBuilder::from(&error)), 1),
        };
        if let Err(error) = self
            .directory
            .protect(&self.output)
            .and_then(|()| self.output.protect_inputs(&paths))
        {
            return error.finish(None, emitter);
        }
        let files = match self.names(paths) {
            Ok(files) => files,
            Err(error) => return emitter.finish(build_error_event(ErrorBuilder::from(&error)), 1),
        };
        if let Err(e) = crate::batch::count(self.count, files.len())
            .and_then(|()| crate::batch::min_count(self.min_count, files.len()))
        {
            return e.finish(None, emitter);
        }
        if self.format != "json" {
            let mut bytes = Vec::new();
            for file in files {
                bytes.extend_from_slice(file.as_bytes());
                if self.format == "lines" && file.contains(['\r', '\n']) {
                    return crate::document::CommandError::runtime(
                        "invalid_line",
                        "Use --to nul for multiline names",
                    )
                    .finish(None, emitter);
                }
                bytes.push(if self.format == "nul" { 0 } else { b'\n' });
            }
            return self.output.publish(emitter, &bytes);
        }
        match serde_json::to_vec(&files) {
            Ok(mut bytes) => {
                bytes.push(b'\n');
                self.output.publish(emitter, &bytes)
            }
            Err(error) => emitter.finish(
                build_error_event(json_error("file_list_failed", &error.to_string())),
                1,
            ),
        }
    }
}
