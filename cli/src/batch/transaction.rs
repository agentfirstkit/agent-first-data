//! Single-writer batches. Record only completed operations in the rollback prefix.
use super::{Budget, Error, Path, PathBuf, ResultOf, count, failure, file, invalid, json};
use crate::{
    document::edit::stage_set,
    file::hash::{FileDigest, digest_file},
    input::open_options,
};
use agent_first_data::{
    document::DocumentFile,
    file::{CheckedPath, ExistingTarget, FileError, Guard},
};
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use std::{
    collections::BTreeSet,
    fs,
    io::Read as _,
    sync::atomic::{AtomicU64, Ordering},
};

static BACKUP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    recovery_file: Option<PathBuf>,
    operations: Vec<Operation>,
}

// Preserve the distinction between a missing precondition and JSON null.
fn present<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(d).map(Some)
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum Operation {
    Set {
        file: PathBuf,
        path: String,
        value: Value,
        #[serde(default)]
        require_existing: bool,
        require_type: Option<String>,
        #[serde(default, deserialize_with = "present")]
        expect: Option<Value>,
    },
    Add {
        file: PathBuf,
        path: String,
        value: Value,
    },
    Unset {
        file: PathBuf,
        path: String,
    },
    Edit {
        file: PathBuf,
        steps: Vec<EditStep>,
    },
    TextReplace {
        file: PathBuf,
        old: String,
        new: String,
        count: Option<std::num::NonZeroUsize>,
    },
    Remove {
        file: PathBuf,
    },
    Copy {
        source: PathBuf,
        destination: PathBuf,
    },
    Rename {
        source: PathBuf,
        destination: PathBuf,
    },
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum EditStep {
    Set { path: String, value: Value },
    Add { path: String, value: Value },
    Unset { path: String },
    Expect { path: String, value: Value },
}
fn edit_steps(doc: &mut DocumentFile, steps: Vec<EditStep>, budget: &mut Budget) -> ResultOf<()> {
    if steps.is_empty() {
        return Err(invalid("Empty edit"));
    }
    doc.ensure_mutable("edit")?;
    for step in steps {
        match step {
            EditStep::Set { path, value } => stage_set(
                doc,
                &path,
                crate::item::Input::Local(value.into()),
                None,
                false,
                None,
                budget,
            )?,
            EditStep::Add { path, value } => {
                crate::document::edit::stage_add(doc, &path, value.into(), budget)?
            }
            EditStep::Unset { path } => {
                doc.unset(&path)?;
            }
            EditStep::Expect { path, value } => {
                let actual = crate::document::read::selected(
                    doc.value(),
                    &path,
                    &agent_first_data::Redactor::new(),
                )?;
                if !actual.equivalent(&value.into()) {
                    return Err(super::Error::runtime(
                        "expectation_failed",
                        "Plan precondition failed",
                    ));
                }
            }
        }
    }
    Ok(())
}

enum Change {
    Remove {
        file: CheckedPath,
        digest: FileDigest,
        before: Option<Vec<u8>>,
        backup: Option<CheckedPath>,
    },
    Text {
        file: CheckedPath,
        before: String,
        after: String,
    },
    Edit {
        doc: Box<DocumentFile>,
        before: String,
    },
    Transfer {
        source: CheckedPath,
        target: CheckedPath,
        digest: FileDigest,
        rename: bool,
        options: file::CopyOptions,
        times: Option<fs::FileTimes>,
        previous: Option<FileDigest>,
        backup: Option<CheckedPath>,
    },
}

fn regular(path: &Path) -> ResultOf<fs::Metadata> {
    let meta = fs::symlink_metadata(path).map_err(failure)?;
    if !meta.is_file() || crate::file::list::is_link(&meta) {
        return Err(invalid("Expected a regular file").field("file", path.display().to_string()));
    }
    Ok(meta)
}

fn verify_bytes(path: &Path, expected: &[u8]) -> ResultOf<()> {
    let meta = regular(path)?;
    if meta.len() != expected.len() as u64 {
        return Err(
            invalid("File differs from staged bytes").field("file", path.display().to_string())
        );
    }
    let mut file = fs::File::open(path).map_err(failure)?;
    let mut buf = [0u8; 65536];
    let mut offset = 0usize;
    loop {
        let n = file.read(&mut buf).map_err(failure)?;
        if n == 0 {
            break;
        }
        if expected.get(offset..offset + n) != Some(&buf[..n]) {
            return Err(
                invalid("File differs from staged bytes").field("file", path.display().to_string())
            );
        }
        offset += n;
    }
    if offset != expected.len() {
        return Err(
            invalid("File differs from staged bytes").field("file", path.display().to_string())
        );
    }
    Ok(())
}

fn verify_digest(path: &Path, expected: FileDigest) -> ResultOf<()> {
    let meta = regular(path)?;
    if meta.len() != expected.size_bytes {
        return Err(
            invalid("File differs from staged bytes").field("file", path.display().to_string())
        );
    }
    if digest_file(path).map_err(failure)? != expected {
        return Err(
            invalid("File differs from staged bytes").field("file", path.display().to_string())
        );
    }
    Ok(())
}

fn next_backup_path(target: &Path) -> ResultOf<CheckedPath> {
    let parent = target
        .parent()
        .ok_or_else(|| invalid("Missing destination parent"))?;
    let seq = BACKUP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let candidate = parent.join(format!(".afdata-stage-backup.{}.{seq}", std::process::id()));
    Guard::new().check(&candidate).map_err(failure)
}

fn backup_for_replace(target: &Path) -> ResultOf<CheckedPath> {
    let options = file::CopyOptions {
        preserve_times: true,
        ..file::CopyOptions::default()
    };
    for _ in 0..128 {
        let backup = next_backup_path(target)?;
        match options.copy(target, &backup, ExistingTarget::Refuse) {
            Ok(_) => return Ok(backup),
            Err(FileError::TargetExists { .. }) => continue,
            Err(error) => return Err(failure(error)),
        }
    }
    Err(invalid("Unable to allocate rollback backup"))
}

fn backup_for_remove(target: &CheckedPath) -> ResultOf<CheckedPath> {
    for _ in 0..128 {
        let backup = next_backup_path(target.as_path())?;
        match file::rename(target, &backup, ExistingTarget::Refuse) {
            Ok(_) => return Ok(backup),
            Err(FileError::TargetExists { .. }) => continue,
            Err(error) => return Err(failure(error)),
        }
    }
    Err(invalid("Unable to allocate rollback backup"))
}

impl Change {
    fn changed(&self) -> bool {
        match self {
            Self::Text { before, after, .. } => before != after,
            Self::Edit { doc, before } => doc.source() != before,
            _ => true,
        }
    }
    fn apply(&mut self) -> ResultOf<()> {
        let changed = self.changed();
        match self {
            Self::Remove {
                file,
                digest,
                backup,
                ..
            } => {
                verify_digest(file.as_path(), *digest)?;
                *backup = Some(backup_for_remove(file)?);
            }
            Self::Text {
                file,
                before,
                after,
            } => {
                verify_bytes(file.as_path(), before.as_bytes())?;
                if changed {
                    file::write_atomic(file.as_path(), after.as_bytes()).map_err(failure)?;
                }
            }
            Self::Edit { doc, before } => {
                verify_bytes(doc.path(), before.as_bytes())?;
                if changed {
                    doc.save()?;
                }
            }
            Self::Transfer {
                source,
                target,
                digest,
                rename,
                options,
                previous,
                backup,
                ..
            } => {
                verify_digest(source.as_path(), *digest)?;
                if *rename {
                    file::rename(source, target, ExistingTarget::Refuse).map_err(failure)?;
                } else {
                    let policy = if let Some(old_digest) = previous {
                        verify_digest(target.as_path(), *old_digest)?;
                        *backup = Some(backup_for_replace(target.as_path())?);
                        ExistingTarget::Replace
                    } else {
                        ExistingTarget::Refuse
                    };
                    options
                        .copy(source.as_path(), target, policy)
                        .map_err(failure)?;
                }
            }
        }
        Ok(())
    }
    fn verify(&self) -> ResultOf<()> {
        match self {
            Self::Remove { file, .. } => match fs::symlink_metadata(file.as_path()) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                _ => Err(invalid("Removal verification failed")),
            },
            Self::Text { file, after, .. } => verify_bytes(file.as_path(), after.as_bytes()),
            Self::Edit { doc, .. } => verify_bytes(doc.path(), doc.source().as_bytes()),
            Self::Transfer { target, digest, .. } => verify_digest(target.as_path(), *digest),
        }
    }
    fn undo(&mut self) -> ResultOf<()> {
        self.verify()?;
        let changed = self.changed();
        match self {
            Self::Remove {
                file,
                digest,
                backup,
                ..
            } => {
                let Some(backup_path) = backup.as_ref() else {
                    return Err(invalid("Missing rollback backup"));
                };
                file::rename(backup_path, file, ExistingTarget::Refuse).map_err(failure)?;
                *backup = None;
                verify_digest(file.as_path(), *digest)?;
            }
            Self::Text { file, before, .. } => {
                if changed {
                    file::write_atomic(file.as_path(), before.as_bytes()).map_err(failure)?;
                }
            }
            Self::Edit { doc, before } => {
                if changed {
                    file::write_atomic(doc.path(), before.as_bytes()).map_err(failure)?;
                    verify_bytes(doc.path(), before.as_bytes())?;
                }
            }
            Self::Transfer {
                source,
                target,
                rename,
                previous,
                backup,
                ..
            } => {
                if *rename {
                    file::rename(target, source, ExistingTarget::Refuse).map_err(failure)?;
                } else if let Some(old_digest) = previous {
                    let Some(backup_path) = backup.as_ref() else {
                        return Err(invalid("Missing rollback backup"));
                    };
                    file::rename(backup_path, target, ExistingTarget::Replace).map_err(failure)?;
                    *backup = None;
                    verify_digest(target.as_path(), *old_digest)?;
                } else {
                    fs::remove_file(target.as_path()).map_err(failure)?;
                }
            }
        }
        Ok(())
    }
    fn cleanup(&mut self) {
        match self {
            Self::Remove { backup, .. } | Self::Transfer { backup, .. } => {
                if let Some(backup_path) = backup.take() {
                    let _ = fs::remove_file(backup_path.as_path());
                }
            }
            Self::Text { .. } | Self::Edit { .. } => {}
        }
    }
}

#[derive(Default)]
pub(super) struct Staging {
    allow_parents: bool,
    replace: bool,
    copy_options: file::CopyOptions,
    recovery: Option<CheckedPath>,
    occupied: BTreeSet<PathBuf>,
    changes: Vec<Change>,
}

pub(super) fn relative(root: &Path, p: &Path) -> ResultOf<CheckedPath> {
    if p.is_absolute() || p.as_os_str().is_empty() {
        return Err(invalid("Expected a relative path"));
    }
    Guard::new()
        .under(root)
        .check(root.join(p))
        .map_err(failure)
}
impl Staging {
    pub(super) fn document(
        &mut self,
        target: PathBuf,
        reuse: bool,
        budget: &mut Budget,
    ) -> ResultOf<&mut DocumentFile> {
        regular(&target)?;
        let index = match self
            .changes
            .iter()
            .position(|c| matches!(c,Change::Edit{doc,..} if doc.path()==target))
        {
            Some(i) if reuse => i,
            Some(_) => return Err(invalid("Repeated file")),
            None => {
                self.claim(&target)?;
                let doc = DocumentFile::open(&target, open_options(None, budget.remaining()))?;
                let before = doc.source().to_owned();
                budget.charge(before.len());
                self.changes.push(Change::Edit {
                    doc: Box::new(doc),
                    before,
                });
                self.changes.len() - 1
            }
        };
        if let Change::Edit { doc, .. } = &mut self.changes[index] {
            Ok(doc)
        } else {
            Err(invalid("Conflicting plan operands"))
        }
    }

    pub(super) fn documents(&self) -> impl Iterator<Item = &DocumentFile> {
        self.changes.iter().filter_map(|change| match change {
            Change::Edit { doc, .. } => Some(doc.as_ref()),
            _ => None,
        })
    }

    pub(super) fn retain_documents(&mut self, paths: &[PathBuf]) {
        let keep: BTreeSet<_> = paths.iter().map(PathBuf::as_path).collect();
        self.changes.retain(|change| match change {
            Change::Edit { doc, .. } => keep.contains(doc.path()),
            _ => true,
        });
    }

    fn claim(&mut self, path: &Path) -> ResultOf<()> {
        let key = if path.try_exists().map_err(failure)? {
            fs::canonicalize(path).map_err(failure)?
        } else {
            path.to_owned()
        };
        if !self.occupied.insert(key) {
            return Err(
                invalid("Conflicting plan operands").field("file", path.display().to_string())
            );
        }
        Ok(())
    }
    fn transfer(&mut self, source: CheckedPath, target: CheckedPath, rename: bool) -> ResultOf<()> {
        let meta = regular(source.as_path())?;
        self.claim(source.as_path())?;
        self.claim(target.as_path())?;
        if !self.allow_parents && !target.as_path().parent().is_some_and(Path::is_dir) {
            return Err(invalid("Missing destination parent"));
        }
        let previous = match fs::symlink_metadata(target.as_path()) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Ok(meta) if self.replace && meta.is_file() && !crate::file::list::is_link(&meta) => {
                Some(digest_file(target.as_path()).map_err(failure)?)
            }
            _ => {
                return Err(
                    invalid("Destination must be absent unless replacing a regular file")
                        .field("file", target.as_path().display().to_string()),
                );
            }
        };
        let digest = digest_file(source.as_path()).map_err(failure)?;
        let times = if self.copy_options.preserve_times {
            Some(
                fs::FileTimes::new()
                    .set_accessed(meta.accessed().map_err(failure)?)
                    .set_modified(meta.modified().map_err(failure)?),
            )
        } else {
            None
        };
        self.changes.push(Change::Transfer {
            options: self.copy_options,
            previous,
            times,
            source,
            target,
            digest,
            rename,
            backup: None,
        });
        Ok(())
    }
    pub(super) fn finish(mut self, apply: bool, matched: usize) -> ResultOf<Value> {
        for change in &self.changes {
            if let Change::Edit { doc, .. } = change {
                doc.validate_round_trip()?;
            }
        }
        let changed = self.changes.iter().filter(|c| c.changed()).count();
        if apply {
            if let Some(path) = &self.recovery {
                let records = self.changes.iter().map(|change| match change {
                    Change::Text{file,before,after}=>json!({"operation":"text_replace","file":file.as_path(),"before":before,"after":after}),
                    Change::Remove{file,before,..}=>json!({"operation":"remove","file":file.as_path(),"before":before.as_deref().unwrap_or_default()}),
                    Change::Edit { doc, before } => json!({"operation":"set","file":doc.path(),"before":before,"after":doc.source()}),
                    Change::Transfer { source, target, rename, .. } => json!({"operation":if *rename{"rename"}else{"copy"},"source":source.as_path(),"destination":target.as_path()})
                }).collect::<Vec<_>>();
                let bytes = serde_json::to_vec(&records).map_err(failure)?;
                let writer = file::AtomicWrite::new(&bytes).existing_target(ExistingTarget::Refuse);
                #[cfg(unix)]
                let writer = writer.unix_mode(0o600);
                writer.write(path.as_path()).map_err(failure)?;
            }
            self.commit(Change::apply)?;
        }
        Ok(json!({
          "code": if apply { "batch_applied" } else { "batch_checked" },
          "complete": true,
          "matched_count": matched,
          "file_count": self.changes.len(),
          "changed_count": if apply { changed } else { 0 },
          "would_change_count": changed,
          "unchanged_count": self.changes.len() - changed,
          "failed_count": 0,
        }))
    }
    fn commit(&mut self, mut apply: impl FnMut(&mut Change) -> ResultOf<()>) -> ResultOf<()> {
        let mut done = 0;
        let len = self.changes.len();
        for index in 0..len {
            let step = {
                let change = &mut self.changes[index];
                apply(change).and_then(|()| {
                    done += 1;
                    change.verify()?;
                    // Reading back the installed bytes can advance the access time.
                    if let Change::Transfer {
                        target,
                        times: Some(times),
                        ..
                    } = change
                    {
                        fs::OpenOptions::new()
                            .read(true)
                            .write(cfg!(windows))
                            .open(target.as_path())
                            .and_then(|file| file.set_times(*times))
                            .map_err(failure)?;
                    }
                    Ok(())
                })
            };
            if let Err(e) = step {
                let mut failed = Vec::new();
                // A parent-directory sync may fail after publication.
                // Count a visible change even if the install returned an error.
                let change = &mut self.changes[index];
                if done == index && change.changed() && change.verify().is_ok() {
                    if !matches!(change, Change::Transfer { .. }) {
                        done += 1;
                    } else {
                        // An external writer could have created the target.
                        failed.push(index);
                    }
                } else if done == index {
                    change.cleanup();
                }
                for i in (0..done).rev() {
                    if self.changes[i].undo().is_err() {
                        failed.push(i);
                    }
                }
                return Err(e.batch_failure(index, failed));
            }
        }
        for change in &mut self.changes {
            change.cleanup();
        }
        Ok(())
    }
}

pub(super) fn copy(
    paths: Vec<PathBuf>,
    dir: PathBuf,
    copy_options: file::CopyOptions,
    root: Option<&Path>,
    (guard, replace): (&Guard, bool),
    required: Option<usize>,
    min_required: Option<usize>,
) -> ResultOf<Value> {
    match fs::symlink_metadata(&dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(Error::runtime(
                "destination_not_found",
                "Destination directory does not exist",
            )
            .field("file", dir.display().to_string()));
        }
        Err(e) => {
            return Err(failure(e).field("file", dir.display().to_string()));
        }
        Ok(meta) if crate::file::list::is_link(&meta) => {
            return Err(Error::runtime(
                "destination_is_link",
                "Destination directory must not be a symbolic link",
            )
            .field("file", dir.display().to_string()));
        }
        Ok(meta) if !meta.is_dir() => {
            return Err(Error::runtime(
                "destination_not_directory",
                "Destination path exists but is not a directory",
            )
            .field("file", dir.display().to_string()));
        }
        Ok(_) => {}
    }
    let mut missing = BTreeSet::new();
    let mut stage = Staging {
        allow_parents: true,
        replace,
        copy_options,
        ..Staging::default()
    };
    let mut n = 0;
    for path in paths {
        n += 1;
        let name = if let Some(root) = root {
            let name = path.strip_prefix(root).map_err(failure)?;
            let mut parent = dir.clone();
            for component in name.parent().unwrap_or(Path::new("")).components() {
                parent.push(component);
                let meta = match fs::symlink_metadata(&parent) {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        guard.check(&parent).map_err(failure)?;
                        missing.insert(parent.clone());
                        continue;
                    }
                    other => other.map_err(failure)?,
                };
                if !meta.is_dir() || crate::file::list::is_link(&meta) {
                    return Err(invalid(
                        "Expected existing destination directories without links",
                    ));
                }
            }
            name
        } else {
            Path::new(
                path.file_name()
                    .ok_or_else(|| invalid("Missing basename"))?,
            )
        };
        guard.check(dir.join(name)).map_err(failure)?;
        stage.transfer(
            Guard::new().check(&path).map_err(failure)?,
            Guard::new()
                .under(&dir)
                .check(dir.join(name))
                .map_err(failure)?,
            false,
        )?;
    }
    count(required, n)?;
    super::min_count(min_required, n)?;
    let mut created = Vec::new();
    let result = (|| {
        for parent in missing {
            fs::create_dir(&parent).map_err(failure)?;
            created.push(parent);
        }
        stage.finish(true, n)
    })();
    if result.is_err() {
        for dir in created.iter().rev() {
            let _ = fs::remove_dir(dir);
        }
    }
    result
}

pub(super) fn plan(
    path: &Path,
    bytes: &[u8],
    apply: bool,
    required: Option<usize>,
    budget: &mut Budget,
    explicit_root: Option<PathBuf>,
    under: Option<PathBuf>,
) -> ResultOf<Value> {
    agent_first_data::document::Format::Json
        .load(std::str::from_utf8(bytes).map_err(|_| invalid("Plan must be UTF-8"))?)
        .map_err(|_| invalid("Expected one JSON plan without duplicate keys"))?;
    let plan: Plan = serde_json::from_slice(bytes).map_err(|e| {
        invalid(format!(
            "Invalid plan near line {}, column {}",
            e.line(),
            e.column()
        ))
    })?;
    let n = plan.operations.len();
    count(required, n)?;
    let stdin = path == Path::new("-");
    let root = if stdin {
        std::env::current_dir().map_err(failure)?
    } else {
        regular(path)?;
        fs::canonicalize(path)
            .map_err(failure)?
            .parent()
            .ok_or_else(|| invalid("Missing plan directory"))?
            .to_owned()
    };
    let root = explicit_root.unwrap_or(root);
    let checked = |p: &Path| -> ResultOf<CheckedPath> {
        let checked = relative(&root, p)?;
        if let Some(bound) = &under {
            Guard::new()
                .under(bound)
                .check(checked.as_path())
                .map_err(failure)?;
        }
        Ok(checked)
    };
    let mut stage = Staging::default();
    if !stdin {
        stage.claim(path)?;
    }
    if let Some(path) = plan.recovery_file {
        let target = checked(&path)?;
        if !matches!(fs::symlink_metadata(target.as_path()),Err(e) if e.kind()==std::io::ErrorKind::NotFound)
            || !target.as_path().parent().is_some_and(Path::is_dir)
        {
            return Err(invalid(
                "Recovery file requires a new name under an existing directory",
            ));
        }
        stage.claim(target.as_path())?;
        stage.recovery = Some(target);
    }
    for op in plan.operations {
        match op {
            Operation::Set {
                file,
                path,
                value,
                require_existing,
                require_type,
                expect,
            } => {
                let target = checked(&file)?.into_path_buf();
                let doc = stage.document(target, true, budget)?;
                stage_set(
                    doc,
                    &path,
                    crate::item::Input::Local(value.into()),
                    require_type,
                    require_existing,
                    expect,
                    budget,
                )?;
            }
            Operation::Add { file, path, value } => edit_steps(
                stage.document(checked(&file)?.into_path_buf(), true, budget)?,
                vec![EditStep::Add { path, value }],
                budget,
            )?,
            Operation::Unset { file, path } => edit_steps(
                stage.document(checked(&file)?.into_path_buf(), true, budget)?,
                vec![EditStep::Unset { path }],
                budget,
            )?,
            Operation::Edit { file, steps } => edit_steps(
                stage.document(checked(&file)?.into_path_buf(), true, budget)?,
                steps,
                budget,
            )?,
            Operation::Remove { file } => {
                let file = checked(&file)?;
                stage.claim(file.as_path())?;
                regular(file.as_path())?;
                let digest = digest_file(file.as_path()).map_err(failure)?;
                let before = if stage.recovery.is_some() {
                    Some(super::read_bytes(file.as_path(), budget)?)
                } else {
                    None
                };
                stage.changes.push(Change::Remove {
                    file,
                    digest,
                    before,
                    backup: None,
                });
            }
            Operation::TextReplace {
                file,
                old,
                new,
                count,
            } => {
                let file = checked(&file)?;
                stage.claim(file.as_path())?;
                regular(file.as_path())?;
                let mut text =
                    agent_first_data::text::TextFile::open(file.as_path(), budget.remaining())
                        .map_err(failure)?;
                text.ensure_replaceable().map_err(failure)?;
                let before = text.content().to_owned();
                budget.charge(before.len());
                let n = count.unwrap_or(std::num::NonZeroUsize::MIN);
                if new.len().saturating_sub(old.len()).saturating_mul(n.get())
                    > budget.remaining() as usize
                {
                    return Err(invalid("Text expansion exceeds plan budget"));
                }
                text.replace(&old, &new, n).map_err(failure)?;
                let after = text.content().to_owned();
                budget.charge(after.len().saturating_sub(before.len()));
                stage.changes.push(Change::Text {
                    file,
                    before,
                    after,
                });
            }
            Operation::Copy {
                source,
                destination,
            } => stage.transfer(checked(&source)?, checked(&destination)?, false)?,
            Operation::Rename {
                source,
                destination,
            } => stage.transfer(checked(&source)?, checked(&destination)?, true)?,
        }
    }
    stage.finish(apply, n)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn failed_compensation_reports_the_unrestored_index_and_prevents_an_unsafe_retry() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let checked = |name: &str| Guard::new().under(dir).check(dir.join(name)).unwrap();
        let mut stage = Staging::default();
        for (from, to) in [("one", "a"), ("two", "b"), ("three", "c")] {
            fs::write(dir.join(from), from).unwrap();
            stage
                .transfer(checked(from), checked(to), false)
                .map_err(|error| error.event(None).0.into_value())
                .unwrap();
        }
        let mut index = 0;
        let failure = stage
            .commit(|change| {
                if index == 2 {
                    // Another writer has taken ownership of an earlier result.
                    fs::write(dir.join("b"), "foreign").unwrap();
                    return Err(invalid("interrupted write"));
                }
                index += 1;
                change.apply()
            })
            .unwrap_err()
            .event(None)
            .0
            .into_value();
        assert_eq!(failure["error"]["change_index"], 2);
        assert_eq!(failure["error"]["rollback"], "incomplete");
        assert_eq!(failure["error"]["commit_state"], "unknown");
        assert_eq!(failure["error"]["rollback_failed_indices"], json!([1]));
        assert!(!dir.join("a").exists());
        assert!(!dir.join("c").exists());
        assert!(stage.commit(Change::apply).is_err());
        assert!(!dir.join("a").exists());
        assert_eq!(fs::read(dir.join("b")).unwrap(), b"foreign");
        // Resolve the conflict explicitly before retrying.
        fs::rename(dir.join("b"), dir.join("saved")).unwrap();
        stage
            .finish(true, 3)
            .map_err(|err| err.event(None).0.into_value())
            .unwrap();
        for (file, value) in [
            ("a", "one"),
            ("b", "two"),
            ("c", "three"),
            ("saved", "foreign"),
        ] {
            assert_eq!(fs::read_to_string(dir.join(file)).unwrap(), value);
        }
    }

    #[test]
    fn a_late_conflict_rolls_back_completed_transfers_without_clobbering() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let checked = |name: &str| Guard::new().under(dir).check(dir.join(name)).unwrap();
        let mut stage = Staging::default();
        for (from, to, rename) in [
            ("one", "a", false),
            ("two", "b", true),
            ("three", "c", false),
        ] {
            fs::write(dir.join(from), from).unwrap();
            stage
                .transfer(checked(from), checked(to), rename)
                .map_err(|error| error.event(None).0.into_value())
                .unwrap();
        }
        fs::write(dir.join("c"), "concurrent").unwrap();
        let error = stage
            .finish(true, 3)
            .unwrap_err()
            .event(None)
            .0
            .into_value();
        assert_eq!(error["error"]["rollback"], "complete");
        assert_eq!(error["error"]["change_index"], 2);
        assert_eq!(error["error"]["complete"], false);
        assert_eq!(fs::read(dir.join("c")).unwrap(), b"concurrent");
        assert_eq!(fs::read(dir.join("two")).unwrap(), b"two");
        assert!(!dir.join("a").exists());
        assert!(!dir.join("b").exists());
    }

    #[test]
    fn replace_and_remove_rollbacks_restore_originals_without_stray_backups() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let checked = |name: &str| Guard::new().under(dir).check(dir.join(name)).unwrap();
        fs::write(dir.join("src_a"), "new-a").unwrap();
        fs::write(dir.join("src_b"), "new-b").unwrap();
        fs::write(dir.join("dst_a"), "old-a").unwrap();
        fs::write(dir.join("dst_b"), "old-b").unwrap();
        fs::write(dir.join("gone"), "keep-me").unwrap();

        let mut stage = Staging {
            replace: true,
            ..Staging::default()
        };
        stage
            .transfer(checked("src_a"), checked("dst_a"), false)
            .map_err(|error| error.event(None).0.into_value())
            .unwrap();
        let gone_path = checked("gone");
        let gone_digest = digest_file(gone_path.as_path()).unwrap();
        stage.changes.push(Change::Remove {
            file: gone_path,
            digest: gone_digest,
            before: None,
            backup: None,
        });
        stage
            .transfer(checked("src_b"), checked("dst_b"), false)
            .map_err(|error| error.event(None).0.into_value())
            .unwrap();

        // Concurrent modification of dst_b forces rollback of dst_a and gone.
        fs::write(dir.join("dst_b"), "concurrent").unwrap();
        let error = stage
            .finish(true, 3)
            .unwrap_err()
            .event(None)
            .0
            .into_value();
        assert_eq!(error["error"]["rollback"], "complete");
        assert_eq!(error["error"]["change_index"], 2);
        assert_eq!(fs::read(dir.join("dst_a")).unwrap(), b"old-a");
        assert_eq!(fs::read(dir.join("dst_b")).unwrap(), b"concurrent");
        assert_eq!(fs::read(dir.join("gone")).unwrap(), b"keep-me");
        let leftover: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".afdata-stage-backup.")
            })
            .collect();
        assert!(leftover.is_empty(), "leftover backups: {leftover:?}");
    }
}
