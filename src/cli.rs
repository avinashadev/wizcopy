//! Command-line definition.
use clap::Parser;
use std::path::PathBuf;

/// Copy files from a USB drive to your Mac faster than Finder.
#[derive(Parser)]
#[command(
    version,
    after_help = "\
Examples:
  wizcopy /Volumes/USB/movie.mkv ~/Movies
  wizcopy --skip /Volumes/USB/Photos ~/Pictures   resume an interrupted copy

Exit codes: 0 success, 1 something was not copied, 2 bad usage, 130 interrupted"
)]
pub struct Cli {
    /// Files or folders to copy
    #[arg(required = true, value_name = "SOURCE")]
    pub sources: Vec<PathBuf>,

    /// Existing folder to copy into
    #[arg(value_name = "DESTINATION")]
    pub dest: PathBuf,

    /// Skip files already copied (same size and date); use this to resume
    #[arg(short, long, conflicts_with = "overwrite")]
    pub skip: bool,

    /// Replace files that already exist
    #[arg(short, long)]
    pub overwrite: bool,

    /// Read every block back after writing it and compare
    #[arg(short, long)]
    pub verify: bool,

    /// Show what would be copied, without copying
    #[arg(short = 'n', long)]
    pub dry_run: bool,

    /// Print errors only
    #[arg(short, long)]
    pub quiet: bool,

    /// Read requests kept in flight
    #[arg(long, value_name = "N", default_value_t = 4,
          value_parser = clap::value_parser!(u8).range(1..=64))]
    pub workers: u8,

    /// Size of each request in KB, a multiple of 16
    #[arg(long, value_name = "KB", default_value_t = 1024, value_parser = block_kb)]
    pub block: usize,
}

fn block_kb(s: &str) -> Result<usize, String> {
    match s.parse::<usize>() {
        Ok(n) if (16..=65536).contains(&n) && n % 16 == 0 => Ok(n),
        _ => Err("must be a multiple of 16 from 16 to 65536".into()),
    }
}

/// What to do about files that are already at the destination.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Existing {
    Fail,
    Skip,
    Overwrite,
}

impl Cli {
    pub fn existing(&self) -> Existing {
        match (self.skip, self.overwrite) {
            (true, _) => Existing::Skip,
            (_, true) => Existing::Overwrite,
            _ => Existing::Fail,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn block_size_is_checked() {
        assert_eq!(block_kb("1024"), Ok(1024));
        for bad in ["0", "17", "65552", "-16", "x"] {
            assert!(block_kb(bad).is_err(), "{bad}");
        }
    }
}
