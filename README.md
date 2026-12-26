# wizcopy

Copies files from a USB drive to your Mac faster than Finder.

Reading a USB drive one block at a time leaves it idle between requests. wizcopy
keeps several 1 MB reads queued, so the drive always has the next one waiting.

## Speed

Measured with a SanDisk USB 3.2 Gen 1 stick (NTFS) and an M3 Pro MacBook on macOS 27.3,
with nothing cached beforehand:

| Copy | Finder | wizcopy | Faster by |
|---|---|---|---|
| 1.87 GB file (average of 4-5 runs) | 314 MB/s | 399 MB/s | 27% |
| ~2 GB folders of large files (2 runs each) | 321 MB/s | 409 MB/s | 27% |
| 23.5 GB file (1 run) | 336 MB/s | 389 MB/s | 16% |

### Compared with other tools

One 994 MB file, same stick and Mac, average of 3 runs each, nothing cached beforehand:

| Tool | Speed | Time |
|---|---|---|
| **wizcopy 0.1.0** | **391 MB/s** | **2.55 s** |
| GNU rsync 3.5.2 (`-a --whole-file`) | 365 MB/s | 2.72 s |
| `ditto` | 360 MB/s | 2.76 s |
| fcp 0.2.2 | 347 MB/s | 2.87 s |
| xcp 0.24.9 | 339 MB/s | 2.94 s |
| Finder | 311 MB/s | 3.20 s |
| `cp` | 264 MB/s | 3.77 s |
| rclone 1.76.1, tuned | 258 MB/s | 3.87 s |
| rclone 1.76.1, default | 155 MB/s | 6.40 s |
| macOS built-in rsync (`-a --whole-file`) | 139 MB/s | 7.16 s |

By default rclone verifies a checksum after each copy, which accounts for much of its
time. The tuned run turns that off (`--ignore-checksum`) and uses 4 streams with 1 MB
chunks. wizcopy ran without `--verify`.

### What makes it fast

The same 994 MB file with one thing changed at a time, median of 3 runs each:

| Version | Speed |
|---|---|
| **Default** (4 workers, 1 MB blocks) | **406 MB/s** |
| 1 worker | 260 MB/s |
| 2 workers | 406 MB/s |
| 256 KB blocks | 366 MB/s |
| 4 MB blocks | 356 MB/s |
| Page cache on for reads | 406 MB/s |
| Page cache on for writes | 405 MB/s |
| No space reserved up front | 407 MB/s |
| 1 worker, page cache on, no space reserved | 352 MB/s |

The gain comes from overlapping reads and the 1 MB block size, which is the largest
request macOS sends to this drive. Bypassing the page cache does not make the copy
faster; it is meant to keep a large copy from pushing other data out of memory. It also
turns off the system's read-ahead, which is why 1 worker alone is slower than a plain copy.

### Limits

That stick cannot be read faster than about 410 MB/s by any method tried, so the gain
depends on your drive. Folders of many small files have not been benchmarked.

## Install

Needs macOS and [Rust](https://rustup.rs).

```sh
git clone https://github.com/avinashadev/wizcopy
cd wizcopy
cargo install --path .
```

## Use

```sh
wizcopy /Volumes/USB/movie.mkv ~/Movies          # one file
wizcopy /Volumes/USB/Photos /Volumes/USB/Docs ~  # several folders
wizcopy --skip /Volumes/USB/Photos ~/Pictures    # resume an interrupted copy
```

| Option | Effect |
|---|---|
| `-s`, `--skip` | Skip files already copied (same size and date) |
| `-o`, `--overwrite` | Replace files that already exist |
| `-v`, `--verify` | Read every block back after writing it and compare |
| `-n`, `--dry-run` | Show what would be copied |
| `-q`, `--quiet` | Print errors only |
| `--workers N` | Read requests kept in flight (default 4) |
| `--block KB` | Size of each request (default 1024) |

Exit codes: `0` success, `1` something was not copied, `2` bad usage, `130` interrupted.

## Behaviour

- Existing files are never touched unless you pass `--overwrite`. If anything would
  clash, wizcopy stops before copying.
- Files are written under a temporary name and renamed when complete, so a partial copy
  never looks finished. Ctrl-C cleans up; press it twice to quit at once.
- A forced quit or crash can leave hidden `.wizcopy-*.part` files in the destination.
  They are safe to delete when no copy is running.
- Dates, permissions, tags, extended attributes and ACLs are kept. Setuid and setgid bits
  are dropped. A folder that already exists keeps its own settings, so folders left by
  an interrupted copy keep the date they were created on your Mac.
- One unreadable file or folder is reported and the rest is still copied.
- When copying a whole drive, system folders such as `.Trashes` and `.Spotlight-V100`
  are left out.

## Code

| File | Role |
|---|---|
| `src/cli.rs` | Command-line options |
| `src/app.rs` | Runs a copy from start to finish |
| `src/plan.rs` | Decides what to copy and finds conflicts |
| `src/engine.rs` | Parallel copy engine |
| `src/progress.rs` | Progress line |
| `src/sys.rs` | macOS system calls |

`cargo test` runs the tests.

## License

[MIT](LICENSE)
