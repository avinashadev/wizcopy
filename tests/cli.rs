use std::fs::{self, File};
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, SystemTime};

struct Tmp(PathBuf);

impl Tmp {
    fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(format!("wizcopy-test-{}-{name}", std::process::id()));
        fs::create_dir_all(p.join("src")).unwrap();
        fs::create_dir_all(p.join("dst")).unwrap();
        Tmp(p)
    }
    fn src(&self) -> PathBuf {
        self.0.join("src")
    }
    fn dst(&self) -> PathBuf {
        self.0.join("dst")
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(args: &[&str], paths: &[&Path]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_wizcopy")).args(args).args(paths).output().unwrap()
}

fn ok(o: &Output) {
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

fn fails_with(o: &Output, text: &str) {
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(!o.status.success());
    assert!(err.contains(text), "unexpected error: {err}");
}

/// Position-dependent bytes, so a misplaced block is detected.
fn data(len: usize) -> Vec<u8> {
    let mut x = 0x9E37_79B9_7F4A_7C15u64;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

fn no_leftovers(dir: &Path) {
    for e in fs::read_dir(dir).unwrap() {
        let n = e.unwrap().file_name();
        assert!(!n.to_string_lossy().ends_with(".part"), "leftover {n:?}");
    }
}

#[test]
fn sizes_around_block_edges_are_exact() {
    let t = Tmp::new("sizes");
    const M: usize = 1 << 20;
    let sizes = [0, 1, 4095, 4096, 16385, M - 1, M, M + 1, 5 * M + 12345];
    for s in sizes {
        fs::write(t.src().join(format!("f{s}")), data(s)).unwrap();
    }
    for (args, sub) in [(&["--verify"][..], "a"), (&["--workers", "9", "--block", "16"], "b")] {
        let d = t.dst().join(sub);
        fs::create_dir(&d).unwrap();
        ok(&run(args, &[&t.src(), &d]));
        for s in sizes {
            assert!(fs::read(d.join(format!("src/f{s}"))).unwrap() == data(s), "size {s}");
        }
        no_leftovers(&d.join("src"));
    }
}

#[test]
fn tree_links_and_metadata_are_kept() {
    let t = Tmp::new("meta");
    let sub = t.src().join("a/ünï 日本");
    fs::create_dir_all(&sub).unwrap();
    fs::create_dir(t.src().join("empty")).unwrap();
    let f = sub.join("x.txt");
    fs::write(&f, "hi").unwrap();
    symlink("x.txt", sub.join("link")).unwrap();
    assert!(Command::new("xattr")
        .args(["-w", "com.test", "v"])
        .arg(&f)
        .status()
        .unwrap()
        .success());
    fs::set_permissions(&f, fs::Permissions::from_mode(0o444)).unwrap();
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_500_000_000);
    File::open(&f).unwrap().set_modified(old).unwrap();
    File::open(&sub).unwrap().set_modified(old).unwrap();

    ok(&run(&[], &[&t.src(), &t.dst()]));

    let out = t.dst().join("src/a/ünï 日本");
    let (a, b) = (fs::metadata(&f).unwrap(), fs::metadata(out.join("x.txt")).unwrap());
    assert_eq!((a.mtime(), a.mode()), (b.mtime(), b.mode()));
    assert_eq!(a.created().unwrap(), b.created().unwrap());
    assert_eq!(fs::metadata(&out).unwrap().modified().unwrap(), old);
    assert_eq!(fs::read_link(out.join("link")).unwrap(), Path::new("x.txt"));
    assert!(t.dst().join("src/empty").is_dir());
    let x = Command::new("xattr").args(["-p", "com.test"]).arg(out.join("x.txt")).output().unwrap();
    assert_eq!(x.stdout, b"v\n");
}

#[test]
fn existing_files_are_safe_by_default() {
    let t = Tmp::new("exist");
    let (s, d) = (t.src().join("f"), t.dst().join("f"));
    fs::write(&s, "new content").unwrap();
    fs::write(&d, "old").unwrap();
    fails_with(&run(&[], &[&s, &t.dst()]), "already exists");
    fails_with(&run(&["--skip"], &[&s, &t.dst()]), "differs");
    assert_eq!(fs::read(&d).unwrap(), b"old");
    ok(&run(&["--overwrite"], &[&s, &t.dst()]));
    assert_eq!(fs::read(&d).unwrap(), b"new content");
}

#[test]
fn skip_resumes_a_partial_copy() {
    let t = Tmp::new("resume");
    fs::write(t.src().join("one"), "1").unwrap();
    ok(&run(&[], &[&t.src(), &t.dst()]));
    fs::write(t.src().join("two"), "2").unwrap();
    let o = run(&["--skip"], &[&t.src(), &t.dst()]);
    ok(&o);
    assert!(String::from_utf8_lossy(&o.stdout).contains("1 already there"));
    assert_eq!(fs::read(t.dst().join("src/two")).unwrap(), b"2");
}

#[test]
fn one_unreadable_file_does_not_stop_the_rest() {
    let t = Tmp::new("unreadable");
    fs::write(t.src().join("bad"), data(3 << 20)).unwrap();
    fs::write(t.src().join("good"), "fine").unwrap();
    fs::set_permissions(t.src().join("bad"), fs::Permissions::from_mode(0o000)).unwrap();
    fails_with(&run(&[], &[&t.src(), &t.dst()]), "bad");
    assert_eq!(fs::read(t.dst().join("src/good")).unwrap(), b"fine");
    assert!(!t.dst().join("src/bad").exists());
    no_leftovers(&t.dst().join("src"));
}

#[test]
fn bad_requests_are_refused() {
    let t = Tmp::new("refuse");
    let inner = t.src().join("inner");
    fs::create_dir(&inner).unwrap();
    fails_with(&run(&[], &[&t.src(), &inner]), "contains the destination");
    fails_with(&run(&[], &[&t.src(), &t.src(), &t.dst()]), "same target");
    fails_with(&run(&[], &[&t.0.join("nope"), &t.dst()]), "nope");
    fails_with(&run(&["--block", "17"], &[&t.src(), &t.dst()]), "multiple of 16");
}

#[test]
fn locked_files_are_copied_and_stay_locked() {
    let t = Tmp::new("locked");
    let (s, d) = (t.src().join("f"), t.dst().join("f"));
    fs::write(&s, "x").unwrap();
    let chflags =
        |f, p: &Path| assert!(Command::new("chflags").arg(f).arg(p).status().unwrap().success());
    chflags("uchg", &s);
    let o = run(&[], &[&s, &t.dst()]);
    let locked = fs::write(&d, "y").is_err();
    chflags("nouchg", &s);
    if d.exists() {
        chflags("nouchg", &d);
    }
    for p in fs::read_dir(t.dst()).unwrap() {
        chflags("nouchg", &p.unwrap().path());
    }
    ok(&o);
    assert!(locked);
    assert_eq!(fs::read(&d).unwrap(), b"x");
}

#[test]
fn skip_and_overwrite_handle_links() {
    let t = Tmp::new("links");
    let (s, d) = (t.src().join("l"), t.dst().join("src/l"));
    symlink("one", &s).unwrap();
    ok(&run(&[], &[&t.src(), &t.dst()]));
    // Move the source link's date away from the copy's.
    assert!(Command::new("touch")
        .args(["-h", "-t", "202001010000"])
        .arg(&s)
        .status()
        .unwrap()
        .success());
    ok(&run(&["--skip"], &[&t.src(), &t.dst()]));
    fs::remove_file(&s).unwrap();
    symlink("two", &s).unwrap();
    fails_with(&run(&["--skip"], &[&t.src(), &t.dst()]), "differs");
    ok(&run(&["--overwrite"], &[&t.src(), &t.dst()]));
    assert_eq!(fs::read_link(&d).unwrap(), Path::new("two"));
    no_leftovers(&t.dst().join("src"));
}

#[test]
fn unreadable_folder_does_not_stop_the_rest() {
    let t = Tmp::new("baddir");
    let bad = t.src().join("bad");
    fs::create_dir(&bad).unwrap();
    fs::write(t.src().join("good"), "fine").unwrap();
    fs::set_permissions(&bad, fs::Permissions::from_mode(0o000)).unwrap();
    let o = run(&[], &[&t.src(), &t.dst()]);
    fs::set_permissions(&bad, fs::Permissions::from_mode(0o755)).unwrap();
    fails_with(&o, "bad");
    assert_eq!(fs::read(t.dst().join("src/good")).unwrap(), b"fine");
}

#[test]
fn a_linked_source_keeps_the_name_it_was_given() {
    let t = Tmp::new("linkname");
    fs::write(t.src().join("real"), "x").unwrap();
    symlink("real", t.src().join("alias")).unwrap();
    ok(&run(&[], &[&t.src().join("alias"), &t.dst()]));
    assert_eq!(fs::read(t.dst().join("alias")).unwrap(), b"x");
}

#[test]
fn setuid_is_dropped() {
    let t = Tmp::new("setuid");
    let s = t.src().join("f");
    fs::write(&s, "x").unwrap();
    fs::set_permissions(&s, fs::Permissions::from_mode(0o6755)).unwrap();
    ok(&run(&[], &[&s, &t.dst()]));
    assert_eq!(fs::metadata(t.dst().join("f")).unwrap().mode() & 0o7777, 0o755);
}

#[test]
fn many_small_files() {
    let t = Tmp::new("many");
    for i in 0..3000 {
        fs::write(t.src().join(format!("f{i}")), format!("{i}")).unwrap();
    }
    ok(&run(&["-q"], &[&t.src(), &t.dst()]));
    for i in 0..3000 {
        assert_eq!(fs::read_to_string(t.dst().join(format!("src/f{i}"))).unwrap(), i.to_string());
    }
}

#[test]
fn interrupt_cleans_up_and_exits_130() {
    let t = Tmp::new("interrupt");
    // Sparse, so it costs nothing to create; tiny blocks keep the copy slow.
    File::create(t.src().join("big")).unwrap().set_len(4 << 30).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_wizcopy"))
        .args(["-q", "--workers", "1", "--block", "16"])
        .args([t.src().join("big"), t.dst()])
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let begun = std::time::Instant::now();
    while fs::read_dir(t.dst()).unwrap().count() == 0 {
        assert!(begun.elapsed() < Duration::from_secs(10), "copy never started");
        std::thread::sleep(Duration::from_millis(5));
    }
    let pid = child.id().to_string();
    assert!(Command::new("kill").args(["-INT", &pid]).status().unwrap().success());
    assert_eq!(child.wait().unwrap().code(), Some(130));
    assert_eq!(fs::read_dir(t.dst()).unwrap().count(), 0);
}

#[test]
fn dry_run_writes_nothing() {
    let t = Tmp::new("dry");
    fs::write(t.src().join("f"), "x").unwrap();
    let o = run(&["-n"], &[&t.src(), &t.dst()]);
    ok(&o);
    assert!(String::from_utf8_lossy(&o.stdout).contains("would copy 1 files"));
    assert_eq!(fs::read_dir(t.dst()).unwrap().count(), 0);
}

#[test]
fn an_existing_folder_keeps_its_settings() {
    let t = Tmp::new("merge");
    let d = t.dst().join("src");
    fs::create_dir(&d).unwrap();
    fs::set_permissions(&d, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(t.src(), fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(t.src().join("f"), "x").unwrap();
    ok(&run(&[], &[&t.src(), &t.dst()]));
    assert_eq!(fs::metadata(&d).unwrap().mode() & 0o7777, 0o700);
    assert_eq!(fs::read(d.join("f")).unwrap(), b"x");
}
