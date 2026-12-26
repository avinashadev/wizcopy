//! Ties the pieces together: plan, copy, then links and folder metadata.
use crate::cli::{Cli, Existing};
use crate::engine::{Engine, Options};
use crate::plan::{self, show, Plan};
use crate::{progress, sys};
use std::fs::{self, File};
use std::io::{self, IsTerminal};
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(sig: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
    // A second Ctrl-C quits at once, in case the drive has stopped answering.
    unsafe { libc::signal(sig, libc::SIG_DFL) };
}

fn stopped() -> bool {
    STOP.load(Ordering::Relaxed)
}

pub fn run(cli: &Cli) -> ExitCode {
    match copy(cli) {
        Ok(errors) => {
            for e in &errors {
                eprintln!("error: {e}");
            }
            if stopped() {
                eprintln!("interrupted: finished files were kept; run again with --skip to resume");
                ExitCode::from(130)
            } else if errors.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Err means nothing was copied; Ok carries the problems met along the way.
fn copy(cli: &Cli) -> Result<Vec<String>, String> {
    let mut plan = plan::build(&cli.sources, &cli.dest, cli.existing())?;
    let mut errors = std::mem::take(&mut plan.problems);
    if cli.dry_run {
        print_plan(&plan);
        return Ok(errors);
    }
    let total = plan.total_bytes();
    let free = sys::free_space(&cli.dest).map_err(|e| format!("{}: {e}", show(&cli.dest)))?;
    let need = plan.space_needed();
    if need > free {
        return Err(format!("not enough space: need {:.1} GB, {:.1} GB free", gb(need), gb(free)));
    }

    let handler = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
    unsafe {
        libc::signal(libc::SIGINT, handler);
        libc::signal(libc::SIGTERM, handler);
    }

    for (_, dst) in &plan.dirs {
        fs::create_dir_all(dst).map_err(|e| format!("{}: {e}", show(dst)))?;
    }

    let start = Instant::now();
    let done = copy_files(cli, &plan, total, start);
    let secs = start.elapsed().as_secs_f64();
    errors.extend(done.errors);

    if !stopped() {
        for (src, dst) in &plan.links {
            if let Err(e) = copy_link(src, dst, cli.existing()) {
                errors.push(format!("{}: {e}", show(src)));
            }
        }
        // Children first: writing into a folder changes its date.
        for (src, dst) in plan.dirs.iter().rev() {
            let r = File::open(src).and_then(|s| sys::copy_metadata(&s, &File::open(dst)?));
            if let Err(e) = r {
                errors.push(format!("{}: {e}", show(dst)));
            }
        }
    }

    if !cli.quiet {
        println!(
            "{} files, {:.2} GB in {secs:.1}s = {:.1} MB/s{}",
            done.files,
            gb(done.bytes),
            gb(done.bytes) * 1000.0 / secs.max(1e-9),
            skipped(&plan)
        );
    }
    Ok(errors)
}

struct Copied {
    files: usize,
    bytes: u64,
    errors: Vec<String>,
}

fn copy_files(cli: &Cli, plan: &Plan, total: u64, start: Instant) -> Copied {
    let opt = Options {
        block: cli.block * 1024,
        verify: cli.verify,
        overwrite: cli.existing() == Existing::Overwrite,
    };
    let engine = Engine::new(&plan.files, &opt, &STOP);
    let finished = AtomicBool::new(false);
    std::thread::scope(|s| {
        let workers: Vec<_> = (0..cli.workers).map(|_| s.spawn(|| engine.work())).collect();
        if !cli.quiet && io::stderr().is_terminal() {
            s.spawn(|| progress::show(|| engine.bytes(), total, start, &finished));
        }
        // Release the progress thread before reporting a panic, or it would wait forever.
        let results: Vec<_> = workers.into_iter().map(|w| w.join()).collect();
        finished.store(true, Ordering::Relaxed);
        for r in results {
            r.expect("worker panicked");
        }
    });
    Copied { files: engine.files(), bytes: engine.bytes(), errors: engine.into_errors() }
}

fn copy_link(src: &Path, dst: &Path, existing: Existing) -> io::Result<()> {
    let target = fs::read_link(src)?;
    if existing != Existing::Overwrite {
        return std::os::unix::fs::symlink(target, dst);
    }
    // Swap it in with a rename, so the old entry survives a failure.
    let tmp = dst.with_file_name(format!(".wizcopy-{}-link.part", std::process::id()));
    std::os::unix::fs::symlink(target, &tmp)?;
    fs::rename(&tmp, dst).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

fn print_plan(plan: &Plan) {
    for f in &plan.files {
        println!("{} -> {}", show(&f.src), show(&f.dst));
    }
    for (src, dst) in &plan.links {
        println!("{} -> {} (link)", show(src), show(dst));
    }
    println!(
        "would copy {} files, {:.2} GB{}",
        plan.files.len(),
        gb(plan.total_bytes()),
        skipped(plan)
    );
}

fn skipped(plan: &Plan) -> String {
    match plan.skipped {
        0 => String::new(),
        n => format!(", {n} already there"),
    }
}

fn gb(bytes: u64) -> f64 {
    bytes as f64 / 1e9
}
