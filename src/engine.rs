//! The copy engine.
//!
//! A USB drive sits idle between requests when it is read one block at a time.
//! Here several workers each hold one request, so the next read is already queued
//! when the previous one completes. Chunks are handed out in file order, which
//! keeps the drive's access pattern sequential.
use crate::plan::{show, FileJob};
use crate::sys::{self, AlignedBuf};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

pub struct Options {
    pub block: usize,
    pub verify: bool,
    pub overwrite: bool,
}

struct OpenFile {
    src: File,
    dst: File,
    tmp: PathBuf,
}

#[derive(Default)]
struct State {
    open: Option<Arc<OpenFile>>,
    done: u64,
    failed: bool,
}

pub struct Engine<'a> {
    files: &'a [FileJob],
    opt: &'a Options,
    cursor: Mutex<(usize, u64)>,
    states: Vec<Mutex<State>>,
    errors: Mutex<Vec<String>>,
    bytes: AtomicU64,
    finished: AtomicUsize,
    stop: &'a AtomicBool,
}

impl<'a> Engine<'a> {
    pub fn new(files: &'a [FileJob], opt: &'a Options, stop: &'a AtomicBool) -> Self {
        Engine {
            files,
            opt,
            cursor: Mutex::new((0, 0)),
            states: files.iter().map(|_| Mutex::default()).collect(),
            errors: Mutex::default(),
            bytes: AtomicU64::new(0),
            finished: AtomicUsize::new(0),
            stop,
        }
    }

    pub fn bytes(&self) -> u64 {
        self.bytes.load(Relaxed)
    }

    /// Files completely copied so far.
    pub fn files(&self) -> usize {
        self.finished.load(Relaxed)
    }

    /// Runs on every worker thread until there is nothing left to hand out.
    pub fn work(&self) {
        let mut buf = AlignedBuf::new(self.opt.block);
        let mut check = self.opt.verify.then(|| AlignedBuf::new(self.opt.block));
        while !self.stop.load(Relaxed) {
            let Some((i, off, len)) = self.claim() else { return };
            if let Err(e) = self.chunk(i, off, buf.slice(len), check.as_mut()) {
                self.fail(i, e);
            }
        }
    }

    /// Next chunk in order. An empty file yields a single zero-length chunk.
    fn claim(&self) -> Option<(usize, u64, usize)> {
        let mut c = self.cursor.lock().unwrap();
        let (i, off) = *c;
        let total = self.files.get(i)?.len;
        let len = (total - off).min(self.opt.block as u64);
        *c = if off + len >= total { (i + 1, 0) } else { (i, off + len) };
        Some((i, off, len as usize))
    }

    fn chunk(
        &self,
        i: usize,
        off: u64,
        buf: &mut [u8],
        check: Option<&mut AlignedBuf>,
    ) -> io::Result<()> {
        let Some(f) = self.open(i)? else { return Ok(()) };
        f.src.read_exact_at(buf, off)?;
        f.dst.write_all_at(buf, off)?;
        if let Some(c) = check {
            let c = c.slice(buf.len());
            f.dst.read_exact_at(c, off)?;
            if c != buf {
                return Err(io::Error::other(format!("verification failed at byte {off}")));
            }
        }
        self.bytes.fetch_add(buf.len() as u64, Relaxed);

        let mut st = self.states[i].lock().unwrap();
        st.done += buf.len() as u64;
        if st.done == self.files[i].len && !st.failed {
            let r = self.finish(i, &f);
            st.open = None;
            drop(st);
            r?;
        }
        Ok(())
    }

    /// Opens the pair on first use. None means the file has already failed.
    fn open(&self, i: usize) -> io::Result<Option<Arc<OpenFile>>> {
        let mut st = self.states[i].lock().unwrap();
        if st.failed {
            return Ok(None);
        }
        if let Some(f) = &st.open {
            return Ok(Some(f.clone()));
        }
        let job = &self.files[i];
        let src = File::open(&job.src)?;
        if src.metadata()?.len() != job.len {
            return Err(io::Error::other("source changed while copying"));
        }
        // Written under a temporary name, so a partial file never looks finished.
        let tmp = job.dst.with_file_name(format!(".wizcopy-{}-{i}.part", std::process::id()));
        let dst =
            OpenOptions::new().read(true).write(true).create_new(true).mode(0o600).open(&tmp)?;
        sys::set_uncached(&src);
        sys::set_uncached(&dst);
        let f = Arc::new(OpenFile { src, dst, tmp });
        st.open = Some(f.clone());
        if job.len > 0 {
            sys::preallocate(&f.dst, job.len);
            f.dst.set_len(job.len)?;
        }
        Ok(Some(f))
    }

    fn finish(&self, i: usize, f: &OpenFile) -> io::Result<()> {
        let dst = &self.files[i].dst;
        // --skip trusts a file with the right name, size and date, so the date goes on
        // before the rename and the data must be on disk before both.
        let dated = f.src.metadata().and_then(|m| f.dst.set_modified(m.modified()?));
        let renamed = dated.and_then(|()| sys::write_barrier(&f.dst)).and_then(|()| {
            if self.opt.overwrite {
                fs::rename(&f.tmp, dst)
            } else {
                sys::rename_excl(&f.tmp, dst)
            }
        });
        if renamed.is_err() {
            let _ = fs::remove_file(&f.tmp);
        }
        renamed?;
        // The rest goes on after it: a locked file can no longer be renamed.
        self.finished.fetch_add(1, Relaxed);
        sys::copy_metadata(&f.src, &f.dst)
            .map_err(|e| io::Error::other(format!("copied, but not all its metadata: {e}")))
    }

    fn fail(&self, i: usize, e: io::Error) {
        let mut st = self.states[i].lock().unwrap();
        if let Some(f) = st.open.take() {
            let _ = fs::remove_file(&f.tmp);
        }
        if !st.failed {
            st.failed = true;
            let msg = format!("{}: {e}", show(&self.files[i].src));
            self.errors.lock().unwrap().push(msg);
        }
        // Do not grind through the rest of a file that is already lost.
        let mut c = self.cursor.lock().unwrap();
        if c.0 == i {
            *c = (i + 1, 0);
        }
    }

    /// Call after the workers have joined: removes files cut short by Ctrl-C.
    pub fn into_errors(self) -> Vec<String> {
        for st in self.states {
            if let Some(f) = st.into_inner().unwrap().open {
                let _ = fs::remove_file(&f.tmp);
            }
        }
        self.errors.into_inner().unwrap()
    }
}
