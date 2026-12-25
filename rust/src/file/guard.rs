//! The path guard: judge a path that is about to be changed or removed, and
//! hand back a [`CheckedPath`] naming it absolutely.
//!
//! The judgment takes its environment (`cwd`, `$HOME`, the system temp roots)
//! as plain arguments rather than reading it directly, so unit tests can supply
//! fabricated values without mutating this process's real `$PWD`/env, both of
//! which are global, shared, and unsafe to mutate from parallel `#[test]`s. The
//! one place that reads the real environment is [`Guard::check`].

use super::FileError;
use crate::{ErrorBuilder, json_error};
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Component, Path, PathBuf};

/// What a path must satisfy before a command may change it.
///
/// Every guard refuses an empty path, a `..` segment, the filesystem root, the
/// home and current directories, and every ancestor of those. The options add
/// containment; all that are given must hold.
///
/// ```no_run
/// # use agent_first_data::file::{self, Guard};
/// # use std::path::Path;
/// # fn demo(out_dir: &Path, name: &str) -> Result<(), Box<dyn std::error::Error>> {
/// let target = Guard::new().under(out_dir).check(out_dir.join(name))?;
/// file::remove(&target)?;
/// # Ok(()) }
/// ```
#[derive(Clone, Debug, Default)]
pub struct Guard {
    under: Vec<PathBuf>,
    under_tmp: bool,
}

impl Guard {
    /// Only the basic rules, with no containment.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The path must be strictly inside `root`. Given more than once, it must
    /// be inside every one.
    #[must_use]
    pub fn under(mut self, root: impl Into<PathBuf>) -> Self {
        self.under.push(root.into());
        self
    }

    /// The path must be strictly inside the platform's temporary area, found
    /// from its fixed structure or a system API and never from `TMPDIR`, `TMP`
    /// or `TEMP`.
    #[must_use]
    pub fn under_tmp(mut self) -> Self {
        self.under_tmp = true;
        self
    }

    /// Judge `path`, which need not exist, against the real environment.
    pub fn check(&self, path: impl AsRef<Path>) -> Result<CheckedPath, GuardError> {
        let cwd = std::env::current_dir()
            .map_err(|error| FileError::io("find the current directory", Path::new("."), error))?;
        // Canonicalized for the same reason `cwd` is: `$HOME` is routinely
        // handed out through a symlink (a CI or sandbox home under a symlinked
        // temp area, a site where `/home` is a link), and comparing a canonical
        // target against a non-canonical home would silently drop the home
        // entry from the reject set. Falling back to the raw value keeps a home
        // that cannot be resolved at all in the set rather than dropping it.
        let home = home_dir().map(|home| resolve_missing_ok(&home).unwrap_or(home));
        let path = path.as_ref();
        let normalized = evaluate(self, path, &cwd, home.as_deref(), &candidate_temp_roots())?;
        let requested_name = final_name(path).unwrap_or_default();
        Ok(CheckedPath {
            path: normalized,
            requested_name,
        })
    }
}

/// An absolute path a [`Guard`] has approved.
///
/// Its parent is resolved; its own final segment never is, so a symbolic link
/// is named as itself. The operations that change or clear a location take only
/// this type, so a path nobody checked does not compile:
///
/// ```compile_fail,E0308
/// # use std::path::Path;
/// agent_first_data::file::remove(Path::new("build"));
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckedPath {
    path: PathBuf,
    /// The final segment as the caller spelled it. `path` has the spelling on
    /// disk, which on a case-insensitive filesystem is the old name of an entry
    /// that is being renamed to this one.
    requested_name: OsString,
}

impl CheckedPath {
    #[must_use]
    pub fn as_path(&self) -> &Path {
        &self.path
    }

    #[must_use]
    pub fn into_path_buf(self) -> PathBuf {
        self.path
    }

    /// The path spelled the way a new entry should be named.
    pub(super) fn as_new_name(&self) -> PathBuf {
        if self.requested_name.is_empty() {
            self.path.clone()
        } else {
            self.path.with_file_name(&self.requested_name)
        }
    }
}

impl AsRef<Path> for CheckedPath {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

/// The final segment as typed, when it is a name.
fn final_name(path: &Path) -> Option<OsString> {
    path.file_name().map(OsStr::to_os_string)
}

/// Which containment requirement a verdict is about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Containment {
    /// The platform's temporary area, asked for by [`Guard::under_tmp`].
    Tmp,
    /// A root the caller named with [`Guard::under`], resolved.
    Under { root: PathBuf },
}

impl std::fmt::Display for Containment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Tmp => f.write_str("the system temporary area"),
            Self::Under { root } => write!(f, "`{}`", root.display()),
        }
    }
}

/// Why a [`Guard`] refused a path. Each variant is one stable error
/// [`code`](Self::code), and `path` is the one it is about: resolved where the
/// verdict is about the place, as given where it is about the spelling.
#[derive(Debug)]
pub enum GuardError {
    /// The path is empty or all whitespace, as an unset variable leaves it.
    EmptyPath,
    /// A containment root is empty or blank. An unset variable landing here
    /// would otherwise silently mean "under the current directory".
    InvalidRoot,
    /// The path spells a `..` segment. Normalization would resolve it away and
    /// hand back a lawful-looking path one or more levels up, which is exactly
    /// how a containment root gets escaped without anything looking wrong: a
    /// caller guarding `"$dir/$name"` under a root above `$dir` sees `..` walk
    /// out of `$dir` and still land inside the root. A destructive operand is
    /// never legitimately addressed by traversal, so it is refused before the
    /// path machinery can launder it.
    TraversalSegment { path: PathBuf },
    /// On Windows, the path or a root is rooted but names no drive.
    #[cfg_attr(not(windows), allow(dead_code))]
    UnnamedDrive { path: PathBuf },
    /// Hit the built-in reject set shared by every guard: the filesystem
    /// root, `$HOME` itself or one of its ancestors, or the current
    /// directory itself or one of its ancestors.
    Rejected { path: PathBuf },
    /// Normalized cleanly, but a containment requirement wants it strictly
    /// inside a root and it is not.
    OutsideContainment {
        containment: Containment,
        path: PathBuf,
    },
    /// Sits inside the containment root, but its final segment is a symlink
    /// pointing outside — so a verb that follows symlinks would act beyond
    /// the root the guard promised.
    SymlinkEscapesContainment {
        containment: Containment,
        path: PathBuf,
        target: PathBuf,
    },
    /// The real filesystem could not be consulted (e.g. `$PWD` itself is
    /// unreadable). Distinct from the other variants: this is an environment
    /// fault, not a verdict about the path.
    File(FileError),
}

impl From<FileError> for GuardError {
    fn from(error: FileError) -> Self {
        Self::File(error)
    }
}

impl GuardError {
    /// The stable error code.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::EmptyPath => "guard_empty_value",
            Self::InvalidRoot => "guard_invalid_root",
            Self::TraversalSegment { .. } => "guard_traversal_segment",
            Self::UnnamedDrive { .. } => "guard_unnamed_drive",
            Self::Rejected { .. } => "guard_rejected_target",
            Self::OutsideContainment { .. } => "guard_outside_containment",
            Self::SymlinkEscapesContainment { .. } => "guard_symlink_escapes_containment",
            Self::File(error) => error.code(),
        }
    }

    /// The path the verdict is about. `None` for a blank one.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        match self {
            Self::EmptyPath | Self::InvalidRoot => None,
            Self::TraversalSegment { path }
            | Self::UnnamedDrive { path }
            | Self::Rejected { path }
            | Self::OutsideContainment { path, .. }
            | Self::SymlinkEscapesContainment { path, .. } => Some(path),
            Self::File(error) => Some(error.path()),
        }
    }
}

impl std::fmt::Display for GuardError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyPath => write!(f, "the path must not be empty or blank"),
            Self::InvalidRoot => write!(f, "a containment root must not be empty or blank"),
            Self::TraversalSegment { path } => write!(
                f,
                "refusing `{}`: it has a `..` segment; name the target directly, because \
                 resolving `..` would silently move the operand out of the directory it appears \
                 to sit in",
                path.display()
            ),
            Self::UnnamedDrive { path } => write!(
                f,
                "refusing `{}`: a rooted path must name its drive (`C:/...`), because the shell \
                 that acts on `/c/...` may read it as a different place from the one checked here",
                path.display()
            ),
            Self::Rejected { path } => write!(
                f,
                "refusing `{}`: it is the filesystem root, the home directory, the \
                 current directory, or an ancestor of one of those",
                path.display()
            ),
            Self::OutsideContainment { containment, path } => write!(
                f,
                "refusing `{}`: it is not strictly inside {containment}",
                path.display()
            ),
            Self::SymlinkEscapesContainment {
                containment,
                path,
                target,
            } => write!(
                f,
                "refusing `{}`: its final segment is a symlink to `{}`, outside {containment}, \
                 so a verb that follows symlinks would act outside it",
                path.display(),
                target.display()
            ),
            Self::File(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for GuardError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::File(error) => error.source(),
            _ => None,
        }
    }
}

/// The error event of a refused path: `file` is the path, `root` the root it is
/// not inside, and `link_target` where a link leads.
impl From<&GuardError> for ErrorBuilder {
    fn from(error: &GuardError) -> Self {
        if let GuardError::File(error) = error {
            return error.into();
        }
        let named = |path: &Path| path.display().to_string().into();
        let mut builder = json_error(error.code(), &error.to_string()).retryable(false);
        if let Some(path) = error.path() {
            builder = builder.field("file", named(path));
        }
        if let GuardError::OutsideContainment { containment, .. }
        | GuardError::SymlinkEscapesContainment { containment, .. } = error
            && let Containment::Under { root } = containment
        {
            builder = builder.field("root", named(root));
        }
        if let GuardError::SymlinkEscapesContainment { target, .. } = error {
            builder = builder.field("link_target", named(target));
        }
        builder
    }
}

/// The pure core: given an already-resolved `cwd`, an optional home
/// directory, and a set of (not-yet-canonicalized) temp-root candidates,
/// decide whether `value` may pass, and if so return its normalized absolute
/// path.
fn evaluate(
    guard: &Guard,
    value: &Path,
    cwd: &Path,
    home: Option<&Path>,
    temp_root_candidates: &[PathBuf],
) -> Result<PathBuf, GuardError> {
    // An all-whitespace value is the same accident as an empty one — a
    // variable filled from a command that printed only blanks — and no
    // destructive operand is legitimately named by it.
    if is_blank(value) {
        return Err(GuardError::EmptyPath);
    }

    // Checked before normalization, because normalization is precisely what
    // would hide it: `..` resolves away and yields a lawful-looking absolute
    // path somewhere above where the caller was looking. Only the path itself is held
    // to this. A root is a position to compare against rather than an operand any
    // verb acts on, it has no blast radius to preserve, and it is resolved in
    // full — so traversal inside it changes nothing about what is protected.
    if value
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(GuardError::TraversalSegment {
            path: value.to_path_buf(),
        });
    }
    refuse_unnamed_drive(value)?;

    let normalized = normalize_target(value, cwd).map_err(unresolved(value))?;
    let canonical_cwd = resolve_missing_ok(cwd).map_err(unresolved(cwd))?;

    if is_rejected(&normalized, &canonical_cwd, home) {
        return Err(GuardError::Rejected { path: normalized });
    }

    let requirements = containment_requirements(guard, temp_root_candidates, cwd)?;
    if requirements.is_empty() {
        return Ok(normalized);
    }

    // Only consulted once, and only where a containment root exists to escape
    // from: `normalize_target` deliberately leaves a final-segment symlink
    // unresolved so a verb acts on the link itself, which is right for `rm`
    // and `mv` but not for the verbs that follow it (`>`, `chmod`, `cp`).
    let link_target = symlink_target(&normalized)?;

    for (containment, roots) in &requirements {
        if !roots
            .iter()
            .any(|root| is_strictly_under(&normalized, root))
        {
            return Err(GuardError::OutsideContainment {
                containment: containment.clone(),
                path: normalized,
            });
        }
        if let Some(target) = &link_target
            && !roots.iter().any(|root| is_strictly_under(target, root))
        {
            return Err(GuardError::SymlinkEscapesContainment {
                containment: containment.clone(),
                path: normalized,
                target: target.clone(),
            });
        }
    }

    Ok(normalized)
}

/// Every containment root set the path must satisfy. Each entry is a
/// set of alternatives — being strictly under any one of them satisfies that
/// requirement — but every entry must be satisfied.
fn containment_requirements(
    guard: &Guard,
    temp_root_candidates: &[PathBuf],
    cwd: &Path,
) -> Result<Vec<(Containment, Vec<PathBuf>)>, GuardError> {
    let mut requirements: Vec<(Containment, Vec<PathBuf>)> = Vec::new();
    if guard.under_tmp {
        requirements.push((
            Containment::Tmp,
            // A candidate that does not resolve on this machine (a per-user
            // directory that does not exist here) is dropped, not an error.
            temp_root_candidates
                .iter()
                .filter_map(|candidate| resolve_missing_ok(candidate).ok())
                .collect(),
        ));
    }
    for root in &guard.under {
        let root = resolve_root(root, cwd)?;
        requirements.push((Containment::Under { root: root.clone() }, vec![root]));
    }
    Ok(requirements)
}

/// Whether a path is empty or only whitespace. One that is not UTF-8 is neither.
fn is_blank(path: &Path) -> bool {
    path.to_str().is_some_and(|text| text.trim().is_empty())
}

/// On Windows, refuse a path that is rooted but names no drive. What it refers
/// to depends on who reads it, so approving it would approve an unknown target.
fn refuse_unnamed_drive(path: &Path) -> Result<(), GuardError> {
    #[cfg(windows)]
    if path.has_root() && !matches!(path.components().next(), Some(Component::Prefix(_))) {
        return Err(GuardError::UnnamedDrive {
            path: path.to_path_buf(),
        });
    }
    #[cfg(not(windows))]
    let _ = path;
    Ok(())
}

/// Normalize a containment root. Unlike the path, a root *is* fully resolved
/// including its final segment: it is a place to compare against, never an
/// operand a verb will act on, so there is no blast radius to preserve — and
/// leaving it unresolved would make a symlinked root (macOS's `/var`) fail to
/// contain its own real children.
fn resolve_root(root: &Path, cwd: &Path) -> Result<PathBuf, GuardError> {
    if is_blank(root) {
        return Err(GuardError::InvalidRoot);
    }
    refuse_unnamed_drive(root)?;
    let absolute = cwd.join(root);
    resolve_missing_ok(&absolute).map_err(unresolved(&absolute))
}

/// A path that could not be resolved against the real filesystem.
fn unresolved(path: &Path) -> impl FnOnce(io::Error) -> GuardError + '_ {
    move |error| FileError::io("resolve", path, error).into()
}

/// Where `path`'s final segment points, if it is a symlink: `None` when there
/// is nothing there or it is not a link. A dangling link still reports its
/// target — a verb that creates through it (`>`) would land exactly there.
fn symlink_target(path: &Path) -> Result<Option<PathBuf>, GuardError> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        // A target that does not exist is explicitly allowed to pass; any
        // other stat failure means the guard cannot classify what it is about
        // to hand over, which is an environment fault, not a pass.
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(FileError::io("inspect", path, err).into()),
    };
    if !metadata.file_type().is_symlink() {
        return Ok(None);
    }
    let link = std::fs::read_link(path).map_err(unresolved(path))?;
    let absolute = if link.is_absolute() {
        link
    } else {
        match path.parent() {
            Some(parent) => parent.join(link),
            None => return Ok(None),
        }
    };
    resolve_missing_ok(&absolute)
        .map(Some)
        .map_err(unresolved(&absolute))
}

/// The built-in reject set: the filesystem/drive/UNC root, `$HOME` itself or an
/// ancestor of it, and the current directory itself or an ancestor of it.
///
/// A filesystem root is universally `path.parent().is_none()` — true for
/// Unix `/`, a Windows drive root (`C:\`), and a Windows UNC share root
/// (`\\server\share`) alike, so no per-platform special case is needed here.
fn is_rejected(normalized: &Path, canonical_cwd: &Path, home: Option<&Path>) -> bool {
    if normalized.parent().is_none() {
        return true;
    }
    if canonical_cwd.starts_with(normalized) {
        return true;
    }
    if let Some(home) = home
        && home.starts_with(normalized)
    {
        return true;
    }
    false
}

/// Whether `target` sits strictly inside `root`: `root` itself does not
/// count, and containment is decided
/// component-wise via [`Path::starts_with`], never by string prefix.
fn is_strictly_under(target: &Path, root: &Path) -> bool {
    target != root && target.starts_with(root)
}

/// Normalize `value` (already known non-empty) into an
/// absolute path.
///
/// The parent is canonicalized — `..`, relative segments, and parent-level
/// symlinks are all resolved against the real filesystem — but the final
/// path segment never is, so a symlink named by `value` is guarded (and later
/// acted on) as itself, not as whatever it points to. A destructive verb
/// resolving through the guard's own output must delete the link, not its
/// target; resolving the final segment here would make the guard the thing
/// that upgrades the blast radius.
///
/// A raw last component of `.` is stripped before this split runs (it names
/// the same entry as no trailing `.` at all, so it must not force resolution
/// through a symlink any more than the bare form would); `..` is not
/// stripped, because unlike `.` it asks to leave the named entry, which does
/// require resolving it as a real, followed directory to find what it is the
/// parent of.
fn normalize_target(value: &Path, cwd: &Path) -> io::Result<PathBuf> {
    let absolute = cwd.join(value);

    let mut components: Vec<Component<'_>> = absolute.components().collect();
    while matches!(components.last(), Some(Component::CurDir)) {
        components.pop();
    }

    if matches!(components.last(), Some(Component::Normal(_))) {
        let Some(Component::Normal(name)) = components.pop() else {
            unreachable!("just matched Some(Component::Normal(_)) above");
        };
        let parent: PathBuf = components.iter().collect();
        let canonical_parent = resolve_missing_ok(&parent)?;
        spell_existing_leaf(&canonical_parent, name)
    } else {
        // Ends in `..`, is bare root/prefix, or emptied out entirely by the
        // `.` strip above (impossible in practice: `cwd` is always absolute,
        // so it contributes at least a root component) — either way there is
        // no unresolved leaf name to protect, so the whole thing resolves.
        let whole: PathBuf = components.iter().collect();
        resolve_missing_ok(&whole)
    }
}

/// Join `name` onto `parent` the way the filesystem spells it, without
/// following a final symlink.
///
/// On a case-insensitive filesystem (APFS, NTFS) `/Users/ROGER` names the home
/// directory as surely as `/Users/roger` does, and Windows also answers to 8.3
/// short names. Every comparison after this one is component-wise, so a leaf
/// kept as typed would walk a protected directory straight past the reject
/// set. A real entry is canonicalized; a symlink is looked up among its
/// parent's entries instead, so the link itself — not its target — is what
/// comes back. A missing leaf has no other spelling and is kept as typed.
///
/// The symlink lookup matches the entry by what it is, not by how its name
/// compares: a filesystem may answer to a spelling that no simple string rule
/// relates to the stored one (APFS finds a link stored in decomposed form when
/// asked in composed form). On Unix the entry is the one with the same device
/// and inode as the typed path; elsewhere names are compared, exactly and then
/// case-insensitively.
///
/// A symlink is never a component of a canonical path, and `parent` already is
/// one, so the leaf's spelling cannot move a symlink into or out of the reject
/// set or a containment root — those are canonical too. When the parent cannot
/// be listed (an execute-only directory), the typed spelling is therefore kept
/// rather than refusing a link the filesystem has already shown exists.
fn spell_existing_leaf(parent: &Path, name: &OsStr) -> io::Result<PathBuf> {
    let joined = parent.join(name);
    let metadata = match std::fs::symlink_metadata(&joined) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(joined),
        Err(err) => return Err(err),
    };
    if !metadata.file_type().is_symlink() {
        return std::fs::canonicalize(&joined).map(plain_form);
    }
    let entries = match std::fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => return Ok(joined),
        Err(err) => return Err(err),
    };
    let mut matches = Vec::new();
    for entry in entries {
        let entry = entry?;
        // The entry stored under exactly the typed name is the one that was
        // just stat'd, on every platform.
        if entry.file_name() == name {
            return Ok(joined);
        }
        if names_same_entry(&entry, name, &metadata)? {
            matches.push(entry.file_name());
        }
    }
    match matches.as_slice() {
        [only] => Ok(parent.join(only)),
        // No unique entry means the guard cannot say what it is handing over,
        // which is a refusal rather than a pass.
        _ => Err(io::Error::other(format!(
            "cannot determine the on-disk spelling of `{}`",
            joined.display()
        ))),
    }
}

/// Whether directory `entry` is the symlink `wanted` describes: the same
/// device and inode, read without following the entry.
#[cfg(unix)]
fn names_same_entry(
    entry: &std::fs::DirEntry,
    _typed: &OsStr,
    wanted: &std::fs::Metadata,
) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    // `DirEntry::metadata` does not traverse a symlink on Unix.
    let found = match entry.metadata() {
        Ok(found) => found,
        // Removed between the listing and the stat: it is not the link.
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err),
    };
    Ok(found.dev() == wanted.dev() && found.ino() == wanted.ino())
}

/// Whether directory `entry` is the symlink typed as `typed`. Without a stable
/// file identity in std here, the name is compared case-insensitively; the
/// caller has already taken an exact match.
#[cfg(not(unix))]
fn names_same_entry(
    entry: &std::fs::DirEntry,
    typed: &OsStr,
    _wanted: &std::fs::Metadata,
) -> io::Result<bool> {
    let entry_name = entry.file_name();
    Ok(entry_name.to_string_lossy().to_lowercase() == typed.to_string_lossy().to_lowercase())
}

/// `realpath`-with-missing-components-allowed: canonicalize (resolve `..`,
/// `.`, and symlinks against the real filesystem) the longest existing
/// prefix of `path`, then lexically apply whatever raw components remain —
/// there is no real filesystem left to consult for them, so nothing beyond
/// simple `.`/`..` bookkeeping is lost by doing that lexically.
///
/// `path` must already be absolute. Walking forward from the root (rather
/// than shrinking from the end) is both simpler and cannot overshoot: a path
/// cannot exist unless its parent does, so the first component that fails to
/// canonicalize is exactly the start of the non-existent tail.
fn resolve_missing_ok(path: &Path) -> io::Result<PathBuf> {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return Ok(plain_form(canonical));
    }

    let components: Vec<Component<'_>> = path.components().collect();
    let root_len = components
        .iter()
        .take_while(|component| matches!(component, Component::Prefix(_) | Component::RootDir))
        .count();
    let root: PathBuf = components[..root_len].iter().collect();
    let mut resolved = std::fs::canonicalize(&root)?;
    let mut existing_len = root_len;

    for extended_len in (root_len + 1)..=components.len() {
        let candidate: PathBuf = components[..extended_len].iter().collect();
        match std::fs::canonicalize(&candidate) {
            Ok(canonical) => {
                resolved = canonical;
                existing_len = extended_len;
            }
            Err(_) => break,
        }
    }

    for component in &components[existing_len..] {
        match component {
            Component::Normal(name) => resolved.push(name),
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            Component::RootDir | Component::Prefix(_) => {}
        }
    }
    Ok(plain_form(resolved))
}

/// Canonicalization on Windows answers in the `\\?\` verbatim form. That is a
/// real path — the shell's file tests and `rm` both take it — but it is not the
/// spelling this guard exists to hand out. Its answer is the operand a caller
/// passes to a verb, and Windows' own shell item API refuses
/// the verbatim form outright, while `.NET` reads its leading backslashes as a
/// UNC share. A guarded operand that the platform's own APIs will not accept is
/// not a guarded operand, so the drive form is restored.
///
/// Only `\\?\C:\…` is rewritten. `\\?\UNC\server\share` and device paths keep
/// their prefix, because for those the plain spelling does not name the same
/// thing. Paths beyond `MAX_PATH` lose verbatim addressing, which is the one
/// cost of this and is not a real loss: the APIs this exists to feed cannot
/// address them either way.
#[cfg(windows)]
pub(super) fn plain_form(path: PathBuf) -> PathBuf {
    use std::path::Prefix;

    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return path;
    };
    let Prefix::VerbatimDisk(letter) = prefix.kind() else {
        return path;
    };
    let mut plain = OsString::from(format!("{}:", letter as char));
    // Everything after the prefix, starting with the root separator, so this
    // stays byte-exact rather than going through a lossy string conversion.
    plain.push(components.as_path().as_os_str());
    PathBuf::from(plain)
}

#[cfg(not(windows))]
pub(super) fn plain_form(path: PathBuf) -> PathBuf {
    path
}

/// `$HOME` on Unix, `%USERPROFILE%` on Windows. Read from the environment —
/// unlike the temp-area roots below, there is no portable non-env system API
/// for "the current user's home directory" without pulling in `getpwuid`
/// (Unix) or a known-folder call (Windows) for what the design treats as a
/// best-effort denylist entry, not the structural guarantee that makes the
/// temporary area refuse to read `TMPDIR`/`TMP`/`TEMP`.
#[cfg(unix)]
fn home_dir() -> Option<PathBuf> {
    non_empty_env("HOME")
}

#[cfg(windows)]
fn home_dir() -> Option<PathBuf> {
    non_empty_env("USERPROFILE")
}

fn non_empty_env(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|value| !value.as_os_str().is_empty())
}

/// The temporary area's containment roots, in the platform's own fixed structure or
/// via a system API — never `TMPDIR`/`TMP`/`TEMP`. Candidates that do not
/// resolve on this machine (a per-user directory that does not exist here)
/// are silently dropped by [`containment_requirements`], not treated as errors.
#[cfg(target_os = "macos")]
fn candidate_temp_roots() -> Vec<PathBuf> {
    let mut roots = vec![
        PathBuf::from("/private/tmp"),
        PathBuf::from("/private/var/tmp"),
    ];
    if let Some(per_user) = darwin_user_temp_dir() {
        roots.push(per_user);
    }
    roots
}

#[cfg(target_os = "macos")]
fn darwin_user_temp_dir() -> Option<PathBuf> {
    // SAFETY: a null buffer with length 0 only asks `confstr` for the
    // required buffer size per `man confstr`; it writes nothing.
    let needed = unsafe { libc::confstr(libc::_CS_DARWIN_USER_TEMP_DIR, std::ptr::null_mut(), 0) };
    if needed == 0 {
        return None;
    }
    let mut buffer = vec![0u8; needed];
    // SAFETY: `buffer` has exactly the `needed` bytes just queried above.
    let written = unsafe {
        libc::confstr(
            libc::_CS_DARWIN_USER_TEMP_DIR,
            buffer.as_mut_ptr().cast(),
            buffer.len(),
        )
    };
    if written == 0 || written > buffer.len() {
        return None;
    }
    // `written` (per `man confstr`) includes the trailing NUL.
    buffer.truncate(written.saturating_sub(1));
    let path = PathBuf::from(String::from_utf8(buffer).ok()?);
    let path = resolve_missing_ok(&path).ok()?;
    // Some runtimes return TMPDIR through confstr too. An API result outside
    // the platform's per-user temp layout must not turn an arbitrary directory
    // into a trusted cleanup root. Resolve first so a symlink cannot bypass it.
    let relative = path.strip_prefix("/private/var/folders").ok()?;
    (relative.components().count() == 3 && relative.file_name() == Some(OsStr::new("T")))
        .then_some(path)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn candidate_temp_roots() -> Vec<PathBuf> {
    // SAFETY: `getuid` takes no arguments and cannot fail.
    let uid = unsafe { libc::getuid() };
    vec![
        PathBuf::from("/tmp"),
        PathBuf::from("/var/tmp"),
        PathBuf::from(format!("/run/user/{uid}")),
    ]
}

#[cfg(windows)]
fn candidate_temp_roots() -> Vec<PathBuf> {
    let mut roots = vec![PathBuf::from(r"C:\Windows\Temp")];
    if let Some(local_app_data) = windows_known_folder::local_app_data() {
        roots.push(local_app_data.join("Temp"));
    }
    roots
}

/// Minimal, dependency-free FFI for `SHGetKnownFolderPath`, so the Windows
/// per-user temp root comes from the known-folder API the design calls for
/// rather than from `%TMP%`/`%TEMP%` (or even `%LOCALAPPDATA%`, which those
/// two are commonly derived from on a default install).
#[cfg(windows)]
mod windows_known_folder {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;

    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    // FOLDERID_LocalAppData: {F1B32785-6FBA-4FCF-9D55-7B8E7F157091}
    const FOLDERID_LOCAL_APP_DATA: Guid = Guid {
        data1: 0xF1B3_2785,
        data2: 0x6FBA,
        data3: 0x4FCF,
        data4: [0x9D, 0x55, 0x7B, 0x8E, 0x7F, 0x15, 0x70, 0x91],
    };

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHGetKnownFolderPath(
            rfid: *const Guid,
            flags: u32,
            token: *mut c_void,
            out_path: *mut *mut u16,
        ) -> i32;
    }

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoTaskMemFree(pv: *mut c_void);
    }

    pub(super) fn local_app_data() -> Option<PathBuf> {
        let mut raw: *mut u16 = std::ptr::null_mut();
        // SAFETY: `raw` is an out-parameter; on a non-negative HRESULT the API
        // fills it with a `CoTaskMemAlloc`'d, NUL-terminated wide string that
        // we free unconditionally below.
        let hresult = unsafe {
            SHGetKnownFolderPath(&FOLDERID_LOCAL_APP_DATA, 0, std::ptr::null_mut(), &mut raw)
        };
        if hresult < 0 || raw.is_null() {
            return None;
        }
        // SAFETY: `raw` is non-null and NUL-terminated, per the API contract
        // on success; we only read up to that terminator.
        let len = unsafe {
            let mut len = 0usize;
            while *raw.add(len) != 0 {
                len += 1;
            }
            len
        };
        // SAFETY: `[raw, raw + len)` was just measured as the initialized,
        // in-bounds portion of the buffer above.
        let units = unsafe { std::slice::from_raw_parts(raw, len) };
        let text = std::ffi::OsString::from_wide(units);
        // SAFETY: `raw` was allocated by `SHGetKnownFolderPath` via
        // `CoTaskMemAlloc` and is freed exactly once, here.
        unsafe { CoTaskMemFree(raw.cast()) };
        Some(PathBuf::from(text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp() -> tempfile::TempDir {
        tempfile::tempdir().expect("failed to create tempdir fixture")
    }

    /// Whether the guard asks for the temporary area.
    const ANYWHERE: bool = false;
    const IN_TMP: bool = true;

    fn evaluate(
        under_tmp: bool,
        value: &str,
        under: Option<&str>,
        cwd: &Path,
        home: Option<&Path>,
        temp_root_candidates: &[PathBuf],
    ) -> Result<PathBuf, GuardError> {
        let guard = Guard {
            under: under.into_iter().map(PathBuf::from).collect(),
            under_tmp,
        };
        super::evaluate(&guard, Path::new(value), cwd, home, temp_root_candidates)
    }

    /// [`evaluate`] with no root of the caller's own.
    fn evaluate_rootless(
        under_tmp: bool,
        value: &str,
        cwd: &Path,
        home: Option<&Path>,
        temp_root_candidates: &[PathBuf],
    ) -> Result<PathBuf, GuardError> {
        evaluate(under_tmp, value, None, cwd, home, temp_root_candidates)
    }

    fn symlink_dir(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(target, link).unwrap();
    }

    #[test]
    fn empty_values_are_rejected_before_touching_the_filesystem() {
        let cwd = temp();
        assert!(matches!(
            evaluate_rootless(ANYWHERE, "", cwd.path(), None, &[]),
            Err(GuardError::EmptyPath)
        ));
    }

    #[test]
    fn filesystem_root_is_always_rejected() {
        let cwd = temp();
        #[cfg(unix)]
        let root = "/";
        #[cfg(windows)]
        let root = "C:\\";
        let result = evaluate_rootless(ANYWHERE, root, cwd.path(), None, &[]);
        assert!(
            matches!(result, Err(GuardError::Rejected { .. })),
            "{result:?}"
        );
    }

    #[test]
    fn home_itself_and_its_ancestors_are_rejected_with_or_without_the_temporary_area() {
        let cwd = temp();
        let home = temp();
        let home_path = resolve_missing_ok(home.path()).unwrap();
        let ancestor = home_path.parent().unwrap().to_path_buf();
        for under_tmp in [ANYWHERE, IN_TMP] {
            let home_result = evaluate_rootless(
                under_tmp,
                home_path.to_str().unwrap(),
                cwd.path(),
                Some(&home_path),
                std::slice::from_ref(&home_path),
            );
            assert!(
                matches!(home_result, Err(GuardError::Rejected { .. })),
                "{under_tmp:?}: {home_result:?}"
            );
            let ancestor_result = evaluate_rootless(
                under_tmp,
                ancestor.to_str().unwrap(),
                cwd.path(),
                Some(&home_path),
                std::slice::from_ref(&ancestor),
            );
            assert!(
                matches!(ancestor_result, Err(GuardError::Rejected { .. })),
                "{under_tmp:?}: {ancestor_result:?}"
            );
        }
    }

    #[test]
    fn cwd_itself_and_its_ancestors_are_rejected_with_or_without_the_temporary_area() {
        let root = temp();
        let cwd = root.path().join("nested");
        std::fs::create_dir(&cwd).unwrap();
        for under_tmp in [ANYWHERE, IN_TMP] {
            let cwd_result = evaluate_rootless(under_tmp, cwd.to_str().unwrap(), &cwd, None, &[]);
            assert!(
                matches!(cwd_result, Err(GuardError::Rejected { .. })),
                "{cwd_result:?}"
            );
            let ancestor_result =
                evaluate_rootless(under_tmp, root.path().to_str().unwrap(), &cwd, None, &[]);
            assert!(
                matches!(ancestor_result, Err(GuardError::Rejected { .. })),
                "{ancestor_result:?}"
            );
        }
    }

    #[test]
    fn no_containment_allows_any_real_directory_outside_the_reject_set() {
        let cwd = temp();
        let elsewhere = temp();
        let result = evaluate_rootless(
            ANYWHERE,
            elsewhere.path().to_str().unwrap(),
            cwd.path(),
            None,
            &[],
        );
        let expected = resolve_missing_ok(elsewhere.path()).unwrap();
        assert_eq!(result.unwrap(), expected);
    }

    #[test]
    fn under_dot_rejects_targets_outside_cwd_and_accepts_children() {
        let cwd = temp();
        let elsewhere = temp();
        let outside = evaluate(
            ANYWHERE,
            elsewhere.path().to_str().unwrap(),
            Some("."),
            cwd.path(),
            None,
            &[],
        );
        assert!(
            matches!(outside, Err(GuardError::OutsideContainment { .. })),
            "{outside:?}"
        );

        let child = cwd.path().join("child");
        std::fs::create_dir(&child).unwrap();
        let inside = evaluate(ANYWHERE, "child", Some("."), cwd.path(), None, &[]);
        assert_eq!(inside.unwrap(), resolve_missing_ok(&child).unwrap());
    }

    #[test]
    fn tmp_path_rejects_real_directories_outside_every_candidate_root() {
        let cwd = temp();
        let tmp_root = temp();
        let elsewhere = temp();
        let outside = evaluate_rootless(
            IN_TMP,
            elsewhere.path().to_str().unwrap(),
            cwd.path(),
            None,
            &[tmp_root.path().to_path_buf()],
        );
        assert!(
            matches!(outside, Err(GuardError::OutsideContainment { .. })),
            "{outside:?}"
        );

        let child = tmp_root.path().join("work");
        std::fs::create_dir(&child).unwrap();
        let inside = evaluate_rootless(
            IN_TMP,
            child.to_str().unwrap(),
            cwd.path(),
            None,
            &[tmp_root.path().to_path_buf()],
        );
        assert_eq!(inside.unwrap(), resolve_missing_ok(&child).unwrap());
    }

    #[test]
    fn tmp_path_containment_root_itself_is_rejected_not_just_ancestors() {
        let cwd = temp();
        let tmp_root = temp();
        let result = evaluate_rootless(
            IN_TMP,
            tmp_root.path().to_str().unwrap(),
            cwd.path(),
            None,
            &[tmp_root.path().to_path_buf()],
        );
        assert!(
            matches!(result, Err(GuardError::OutsideContainment { .. })),
            "{result:?}"
        );
    }

    #[test]
    fn nonexistent_target_passes_lexically_when_otherwise_lawful() {
        let cwd = temp();
        let missing = cwd.path().join("does-not-exist-yet");
        let result = evaluate(
            ANYWHERE,
            missing.to_str().unwrap(),
            Some("."),
            cwd.path(),
            None,
            &[],
        );
        let canonical_cwd = resolve_missing_ok(cwd.path()).unwrap();
        assert_eq!(result.unwrap(), canonical_cwd.join("does-not-exist-yet"));
    }

    #[test]
    fn nonexistent_target_under_a_nonexistent_parent_still_passes() {
        let cwd = temp();
        let missing = cwd.path().join("a").join("b").join("c");
        let result = evaluate(
            ANYWHERE,
            missing.to_str().unwrap(),
            Some("."),
            cwd.path(),
            None,
            &[],
        );
        let canonical_cwd = resolve_missing_ok(cwd.path()).unwrap();
        assert_eq!(result.unwrap(), canonical_cwd.join("a").join("b").join("c"));
    }

    /// The value handed back is the one a caller pastes into a verb, so it
    /// must be a spelling the platform's own APIs accept. Canonicalization
    /// answers in the `\\?\` verbatim form on Windows, which the shell's item
    /// API refuses outright and .NET reads as a UNC share — a guarded operand
    /// nothing downstream can use. Pinned here because the cost of losing it is
    /// paid on a platform most of this suite's runs never touch.
    #[cfg(windows)]
    #[test]
    fn windows_output_is_the_drive_form_not_the_verbatim_one() {
        let cwd = temp();
        let nested = cwd.path().join("out");
        std::fs::create_dir_all(&nested).unwrap();

        let resolved = resolve_missing_ok(&nested).unwrap();
        let printed = resolved.to_string_lossy();
        assert!(
            !printed.starts_with(r"\\?\"),
            "guard printed the verbatim form: {printed}"
        );
        let mut characters = printed.chars();
        assert!(characters.next().is_some_and(|c| c.is_ascii_alphabetic()));
        assert_eq!(characters.next(), Some(':'));

        // Still the same directory, not merely a shorter string.
        assert_eq!(
            std::fs::canonicalize(&resolved).unwrap(),
            std::fs::canonicalize(&nested).unwrap()
        );
    }

    /// Normalization still cancels `..`, and must: `--under ROOT` is resolved
    /// through the same machinery, and a root handed over via traversal has to
    /// name the right directory. What changed is that VALUE no longer reaches
    /// it — `evaluate` refuses a traversal segment first, so this laundering
    /// can no longer be aimed at a destructive operand.
    #[test]
    fn dot_dot_lexically_cancels_a_nonexistent_component() {
        let cwd = temp();
        let value = cwd.path().join("missing-dir").join("..").join("sibling");
        let normalized = normalize_target(&value, cwd.path()).unwrap();
        let canonical_cwd = resolve_missing_ok(cwd.path()).unwrap();
        assert_eq!(normalized, canonical_cwd.join("sibling"));

        let refused = evaluate(
            ANYWHERE,
            value.to_str().unwrap(),
            Some("."),
            cwd.path(),
            None,
            &[],
        );
        assert!(
            matches!(refused, Err(GuardError::TraversalSegment { .. })),
            "{refused:?}"
        );
    }

    #[test]
    fn embedded_dot_dot_through_a_real_symlink_resolves_the_true_parent() {
        // link -> child, so on a system that resolves the link before
        // applying `..`, `link/../sibling` lands next to `child`'s real
        // parent rather than textually next to `link`.
        let root = temp();
        let real_parent = root.path().join("real_parent");
        std::fs::create_dir(&real_parent).unwrap();
        let child = real_parent.join("child");
        std::fs::create_dir(&child).unwrap();
        let link = root.path().join("link");
        symlink_dir(&child, &link);

        let value = link.join("..").join("sibling");
        let cwd = temp();
        let normalized = normalize_target(&value, cwd.path()).unwrap();
        // The two platforms genuinely disagree here, and the guard follows each
        // rather than imposing one. Windows collapses `..` lexically before the
        // filesystem is consulted at all, so `link/..` is the link's textual
        // parent; POSIX resolves the link first and lands in the target's real
        // parent. Either way the answer is the directory that platform's own
        // verbs would act in for the same string, which is the property the
        // guard owes its caller — so this is asserted per platform instead of
        // being flattened into one expectation that would be wrong somewhere.
        #[cfg(unix)]
        let expected = resolve_missing_ok(&real_parent).unwrap().join("sibling");
        #[cfg(windows)]
        let expected = resolve_missing_ok(root.path()).unwrap().join("sibling");
        assert_eq!(normalized, expected);

        // Same story as the lexical case: the resolution is still correct and
        // still needed for `--under`, but VALUE is refused before reaching it.
        let refused = evaluate_rootless(ANYWHERE, value.to_str().unwrap(), cwd.path(), None, &[]);
        assert!(
            matches!(refused, Err(GuardError::TraversalSegment { .. })),
            "{refused:?}"
        );
    }

    #[test]
    fn final_symlink_segment_is_not_resolved_to_its_target() {
        let root = temp();
        let target_dir = root.path().join("target_dir");
        std::fs::create_dir(&target_dir).unwrap();
        let link = root.path().join("link_name");
        symlink_dir(&target_dir, &link);

        let cwd = temp();
        let result =
            evaluate_rootless(ANYWHERE, link.to_str().unwrap(), cwd.path(), None, &[]).unwrap();
        let canonical_root = resolve_missing_ok(root.path()).unwrap();
        assert_eq!(result, canonical_root.join("link_name"));
        assert_ne!(result, resolve_missing_ok(&target_dir).unwrap());
    }

    /// A case-insensitive filesystem answers to any spelling of a protected
    /// directory; the guard has to recognise every one of them.
    #[test]
    fn a_differently_cased_spelling_of_a_protected_directory_is_rejected() {
        let cwd = temp();
        let home = temp();
        let home_path = resolve_missing_ok(&home.path().join("Home")).unwrap();
        std::fs::create_dir(&home_path).unwrap();
        let upper = home_path.with_file_name("HOME");
        if std::fs::symlink_metadata(&upper).is_err() {
            // Case-sensitive filesystem: `HOME` is a different, missing entry.
            return assert!(
                evaluate_rootless(
                    ANYWHERE,
                    upper.to_str().unwrap(),
                    cwd.path(),
                    Some(&home_path),
                    &[]
                )
                .is_ok()
            );
        }
        let result = evaluate_rootless(
            ANYWHERE,
            upper.to_str().unwrap(),
            cwd.path(),
            Some(&home_path),
            &[],
        );
        assert!(
            matches!(result, Err(GuardError::Rejected { ref path }) if path == &home_path),
            "{result:?}"
        );
    }

    #[test]
    fn a_differently_cased_symlink_is_spelled_as_the_link_not_its_target() {
        let root = temp();
        let target_dir = root.path().join("target_dir");
        std::fs::create_dir(&target_dir).unwrap();
        symlink_dir(&target_dir, &root.path().join("link_name"));
        let upper = root.path().join("LINK_NAME");
        if std::fs::symlink_metadata(&upper).is_err() {
            return;
        }
        let cwd = temp();
        let result =
            evaluate_rootless(ANYWHERE, upper.to_str().unwrap(), cwd.path(), None, &[]).unwrap();
        assert_eq!(
            result,
            resolve_missing_ok(root.path()).unwrap().join("link_name")
        );
    }

    #[test]
    fn trailing_dot_behaves_exactly_like_the_bare_form() {
        let root = temp();
        let target_dir = root.path().join("target_dir");
        std::fs::create_dir(&target_dir).unwrap();
        let link = root.path().join("link_name");
        symlink_dir(&target_dir, &link);

        let cwd = temp();
        let bare =
            evaluate_rootless(ANYWHERE, link.to_str().unwrap(), cwd.path(), None, &[]).unwrap();
        let with_dot = evaluate_rootless(
            ANYWHERE,
            link.join(".").to_str().unwrap(),
            cwd.path(),
            None,
            &[],
        )
        .unwrap();
        assert_eq!(bare, with_dot);
    }

    #[test]
    fn containment_root_symlink_is_resolved_before_comparison() {
        // Mirrors macOS's real `/var` -> `/private/var`: the root candidate
        // itself is a symlink, and a target reached through it must still be
        // recognized as contained once both sides are canonicalized.
        let root = temp();
        let real_root = root.path().join("real_root");
        std::fs::create_dir(&real_root).unwrap();
        let root_link = root.path().join("root_link");
        symlink_dir(&real_root, &root_link);

        let child = root_link.join("work");
        std::fs::create_dir(root.path().join("real_root").join("work")).unwrap();
        let cwd = temp();
        let result = evaluate_rootless(
            IN_TMP,
            child.to_str().unwrap(),
            cwd.path(),
            None,
            std::slice::from_ref(&root_link),
        );
        let expected = resolve_missing_ok(&real_root).unwrap().join("work");
        assert_eq!(result.unwrap(), expected);
    }

    #[test]
    fn missing_temp_root_candidate_is_skipped_not_an_error() {
        let cwd = temp();
        let tmp_root = temp();
        let missing_root = tmp_root.path().join("does-not-exist-root");
        let child = tmp_root.path().join("work");
        std::fs::create_dir(&child).unwrap();
        let result = evaluate_rootless(
            IN_TMP,
            child.to_str().unwrap(),
            cwd.path(),
            None,
            &[missing_root, tmp_root.path().to_path_buf()],
        );
        assert_eq!(result.unwrap(), resolve_missing_ok(&child).unwrap());
    }

    #[test]
    fn relative_value_resolves_against_the_supplied_cwd() {
        let cwd = temp();
        let child = cwd.path().join("child");
        std::fs::create_dir(&child).unwrap();
        let result = evaluate_rootless(ANYWHERE, "child", cwd.path(), None, &[]).unwrap();
        assert_eq!(result, resolve_missing_ok(&child).unwrap());
    }

    #[test]
    fn all_whitespace_value_is_rejected_like_an_empty_one() {
        let cwd = temp();
        for blank in ["   ", "\t", " \t "] {
            let result = evaluate_rootless(ANYWHERE, blank, cwd.path(), None, &[]);
            assert!(matches!(result, Err(GuardError::EmptyPath)), "{result:?}");
        }
    }

    #[test]
    fn final_symlink_pointing_outside_the_containment_root_is_rejected() {
        let cwd = temp();
        let tmp_root = temp();
        let elsewhere = temp();
        let escape = elsewhere.path().join("real-target");
        std::fs::create_dir(&escape).unwrap();
        let link = tmp_root.path().join("escape_link");
        symlink_dir(&escape, &link);

        let result = evaluate_rootless(
            IN_TMP,
            link.to_str().unwrap(),
            cwd.path(),
            None,
            &[tmp_root.path().to_path_buf()],
        );
        assert!(
            matches!(result, Err(GuardError::SymlinkEscapesContainment { .. })),
            "{result:?}"
        );
    }

    #[test]
    fn final_symlink_staying_inside_the_containment_root_still_passes_unresolved() {
        let cwd = temp();
        let tmp_root = temp();
        let sibling = tmp_root.path().join("sibling");
        std::fs::create_dir(&sibling).unwrap();
        let link = tmp_root.path().join("inside_link");
        symlink_dir(&sibling, &link);

        let result = evaluate_rootless(
            IN_TMP,
            link.to_str().unwrap(),
            cwd.path(),
            None,
            &[tmp_root.path().to_path_buf()],
        )
        .unwrap();
        // Contained, so it passes — and still as the link itself, so `rm`
        // removes the link rather than `sibling`.
        assert_eq!(
            result,
            resolve_missing_ok(tmp_root.path())
                .unwrap()
                .join("inside_link")
        );
    }

    #[test]
    fn a_dangling_final_symlink_is_judged_by_where_it_would_create() {
        let cwd = temp();
        let tmp_root = temp();
        let elsewhere = temp();
        let link = tmp_root.path().join("dangling");
        // Nothing exists at the target: `rm` would still only unlink, but `>`
        // would create the file out there, so containment must be decided on
        // the target's location, not on whether it exists yet.
        symlink_dir(&elsewhere.path().join("not-created-yet"), &link);

        let result = evaluate_rootless(
            IN_TMP,
            link.to_str().unwrap(),
            cwd.path(),
            None,
            &[tmp_root.path().to_path_buf()],
        );
        assert!(
            matches!(result, Err(GuardError::SymlinkEscapesContainment { .. })),
            "{result:?}"
        );
    }

    #[test]
    fn no_containment_has_no_root_so_a_symlink_is_never_an_escape() {
        let cwd = temp();
        let root = temp();
        let elsewhere = temp();
        let link = root.path().join("escape_link");
        symlink_dir(elsewhere.path(), &link);

        let result = evaluate_rootless(ANYWHERE, link.to_str().unwrap(), cwd.path(), None, &[]);
        assert_eq!(
            result.unwrap(),
            resolve_missing_ok(root.path()).unwrap().join("escape_link")
        );
    }

    #[test]
    fn under_root_anchors_a_target_no_system_root_covers() {
        let cwd = temp();
        let anchor = temp();
        let child = anchor.path().join("build");
        std::fs::create_dir(&child).unwrap();

        let inside = evaluate(
            ANYWHERE,
            child.to_str().unwrap(),
            Some(anchor.path().to_str().unwrap()),
            cwd.path(),
            None,
            &[],
        );
        assert_eq!(inside.unwrap(), resolve_missing_ok(&child).unwrap());

        let elsewhere = temp();
        let outside = evaluate(
            ANYWHERE,
            elsewhere.path().to_str().unwrap(),
            Some(anchor.path().to_str().unwrap()),
            cwd.path(),
            None,
            &[],
        );
        assert!(
            matches!(
                outside,
                Err(GuardError::OutsideContainment {
                    containment: Containment::Under { .. },
                    ..
                })
            ),
            "{outside:?}"
        );
    }

    #[test]
    fn under_root_itself_is_rejected_like_every_other_containment_root() {
        let cwd = temp();
        let anchor = temp();
        let result = evaluate(
            ANYWHERE,
            anchor.path().to_str().unwrap(),
            Some(anchor.path().to_str().unwrap()),
            cwd.path(),
            None,
            &[],
        );
        assert!(
            matches!(result, Err(GuardError::OutsideContainment { .. })),
            "{result:?}"
        );
    }

    #[test]
    fn a_blank_under_root_is_rejected_rather_than_meaning_the_current_directory() {
        let cwd = temp();
        let child = cwd.path().join("child");
        std::fs::create_dir(&child).unwrap();
        for blank in ["", "   ", "\n"] {
            let result = evaluate(
                ANYWHERE,
                child.to_str().unwrap(),
                Some(blank),
                cwd.path(),
                None,
                &[],
            );
            assert!(
                matches!(result, Err(GuardError::InvalidRoot)),
                "{blank:?}: {result:?}"
            );
        }
    }

    #[test]
    fn both_containments_must_both_be_satisfied() {
        let cwd = temp();
        let tmp_root = temp();
        let inside_tmp = tmp_root.path().join("work");
        std::fs::create_dir(&inside_tmp).unwrap();
        let unrelated_anchor = temp();

        // Contained by the temporary area, but not by the caller's anchor.
        let result = evaluate(
            IN_TMP,
            inside_tmp.to_str().unwrap(),
            Some(unrelated_anchor.path().to_str().unwrap()),
            cwd.path(),
            None,
            &[tmp_root.path().to_path_buf()],
        );
        assert!(
            matches!(
                result,
                Err(GuardError::OutsideContainment {
                    containment: Containment::Under { .. },
                    ..
                })
            ),
            "{result:?}"
        );

        // Contained by the anchor, but not by the temporary area.
        let outside_tmp = unrelated_anchor.path().join("work");
        std::fs::create_dir(&outside_tmp).unwrap();
        let result = evaluate(
            IN_TMP,
            outside_tmp.to_str().unwrap(),
            Some(unrelated_anchor.path().to_str().unwrap()),
            cwd.path(),
            None,
            &[tmp_root.path().to_path_buf()],
        );
        assert!(
            matches!(
                result,
                Err(GuardError::OutsideContainment {
                    containment: Containment::Tmp,
                    ..
                })
            ),
            "{result:?}"
        );
    }

    #[test]
    fn under_root_is_resolved_through_its_own_symlink() {
        let cwd = temp();
        let root = temp();
        let real_anchor = root.path().join("real_anchor");
        std::fs::create_dir(&real_anchor).unwrap();
        let anchor_link = root.path().join("anchor_link");
        symlink_dir(&real_anchor, &anchor_link);
        let child = real_anchor.join("build");
        std::fs::create_dir(&child).unwrap();

        let result = evaluate(
            ANYWHERE,
            child.to_str().unwrap(),
            Some(anchor_link.to_str().unwrap()),
            cwd.path(),
            None,
            &[],
        );
        assert_eq!(result.unwrap(), resolve_missing_ok(&child).unwrap());
    }
}
