//! Walks the sources and decides what to copy, before anything is written.
use crate::cli::Existing;
use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// Bookkeeping that systems keep at the top of a volume; often unreadable, never user data.
const VOLUME_SYSTEM_DIRS: [&str; 7] = [
    ".Spotlight-V100",
    ".Trashes",
    ".fseventsd",
    ".TemporaryItems",
    ".DocumentRevisions-V100",
    "System Volume Information",
    "$RECYCLE.BIN",
];

pub struct FileJob {
    pub src: PathBuf,
    pub dst: PathBuf,
    pub len: u64,
}

#[derive(Default)]
pub struct Plan {
    /// Folders to create. Parents always come before their children.
    pub dirs: Vec<(PathBuf, PathBuf)>,
    pub files: Vec<FileJob>,
    pub links: Vec<(PathBuf, PathBuf)>,
    pub skipped: usize,
    /// Size of the existing files that will be replaced.
    pub replaced_bytes: u64,
    /// Things that cannot be copied. They do not stop the rest.
    pub problems: Vec<String>,
    seen: HashSet<String>,
}

pub fn build(sources: &[PathBuf], dest: &Path, existing: Existing) -> Result<Plan, String> {
    let dest = dest.canonicalize().map_err(|e| format!("destination {}: {e}", show(dest)))?;
    if !dest.is_dir() {
        return Err(format!("destination {} is not a folder", show(&dest)));
    }
    let mut plan = Plan::default();
    for s in sources {
        let real = s.canonicalize().map_err(|e| format!("{}: {e}", show(s)))?;
        if real.is_dir() && dest.starts_with(&real) {
            return Err(format!("{} contains the destination", show(s)));
        }
        // Keep the name as typed, so a link's target does not rename the copy.
        // Paths like "." have no name of their own; use the real folder's.
        let name = s
            .file_name()
            .or(real.file_name())
            .ok_or_else(|| format!("{}: cannot copy the root folder", show(s)))?;
        plan.add(&real, dest.join(name), existing)?;
    }
    Ok(plan)
}

impl Plan {
    pub fn total_bytes(&self) -> u64 {
        self.files.iter().map(|f| f.len).sum()
    }

    /// Replaced files give their space back, but each new one is written first.
    pub fn space_needed(&self) -> u64 {
        let largest = self.files.iter().map(|f| f.len).max().unwrap_or(0);
        self.total_bytes().saturating_sub(self.replaced_bytes).max(largest)
    }

    /// Err is a conflict that should stop the copy before it starts.
    fn add(&mut self, src: &Path, dst: PathBuf, existing: Existing) -> Result<(), String> {
        let md = match fs::symlink_metadata(src) {
            Ok(md) => md,
            Err(e) => {
                self.problem(src, &e);
                return Ok(());
            }
        };
        // USB drives and default APFS ignore case; two names that differ only by
        // case would overwrite each other here.
        if !self.seen.insert(dst.to_string_lossy().to_lowercase()) {
            return Err(format!("two sources map to the same target {}", show(&dst)));
        }
        let old = fs::symlink_metadata(&dst).ok();
        if md.is_dir() {
            if old.as_ref().is_some_and(|o| !o.is_dir()) {
                return Err(format!("{} exists and is not a folder", show(&dst)));
            }
            return self.add_dir(src, dst, old.is_none(), existing);
        }
        if !md.is_file() && !md.is_symlink() {
            self.problem(src, &"not a regular file, skipped");
            return Ok(());
        }
        if let Some(old) = old {
            if old.is_dir() {
                return Err(format!("{} exists and is a folder", show(&dst)));
            }
            let hint = match existing {
                Existing::Overwrite => None,
                Existing::Skip if same(src, &md, &dst, &old) => {
                    self.skipped += 1;
                    return Ok(());
                }
                Existing::Skip => Some("differs from the source (use --overwrite)"),
                Existing::Fail => Some("already exists (use --skip or --overwrite)"),
            };
            if let Some(hint) = hint {
                return Err(format!("{} {hint}", show(&dst)));
            }
            self.replaced_bytes += old.len();
        }
        if md.is_symlink() {
            self.links.push((src.to_path_buf(), dst));
        } else {
            self.files.push(FileJob { src: src.to_path_buf(), dst, len: md.len() });
        }
        Ok(())
    }

    fn add_dir(
        &mut self,
        src: &Path,
        dst: PathBuf,
        is_new: bool,
        existing: Existing,
    ) -> Result<(), String> {
        let entries = match fs::read_dir(src).and_then(Iterator::collect::<Result<Vec<_>, _>>) {
            Ok(entries) => entries,
            Err(e) => {
                self.problem(src, &e);
                return Ok(());
            }
        };
        let mut names: Vec<_> = entries.iter().map(fs::DirEntry::file_name).collect();
        if is_mount_point(src) {
            names.retain(|n| !VOLUME_SYSTEM_DIRS.iter().any(|s| n == s));
        }
        names.sort();
        // A folder that is already there keeps its own dates and permissions.
        if is_new {
            self.dirs.push((src.to_path_buf(), dst.clone()));
        }
        for n in names {
            self.add(&src.join(&n), dst.join(&n), existing)?;
        }
        Ok(())
    }

    fn problem(&mut self, p: &Path, why: &dyn std::fmt::Display) {
        self.problems.push(format!("{}: {why}", show(p)));
    }
}

/// Links are compared by target, files by size and modification time
/// (2 s slack: FAT stores even seconds only).
fn same(src: &Path, a: &fs::Metadata, dst: &Path, b: &fs::Metadata) -> bool {
    if a.is_symlink() || b.is_symlink() {
        return matches!((fs::read_link(src), fs::read_link(dst)), (Ok(x), Ok(y)) if x == y);
    }
    a.len() == b.len() && (a.mtime() - b.mtime()).abs() <= 2
}

fn is_mount_point(p: &Path) -> bool {
    let dev = |p: &Path| fs::metadata(p).map(|m| m.dev()).ok();
    p.parent().is_some_and(|up| dev(up) != dev(p))
}

/// A path safe to print: names on a foreign drive may contain terminal escapes.
pub fn show(p: &Path) -> String {
    p.to_string_lossy().replace(|c: char| c.is_control(), "\u{FFFD}")
}
