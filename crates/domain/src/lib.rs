//! Offline domain logic for AnimeConsole. No filesystem, service or clock dependencies.
#![forbid(unsafe_code)]

use std::fmt;

// Only literal patterns can reach the compiler. A failed match (including a
// backtrack limit) is an error, never an excuse to try a less specific rule.
macro_rules! rx {
    ($source:literal) => {{
        static RE: std::sync::LazyLock<fancy_regex::Regex> = std::sync::LazyLock::new(|| {
            fancy_regex::RegexBuilder::new(concat!("(?i)", $source))
                .backtrack_limit(200_000)
                .build()
                .expect("built-in pattern must compile")
        });
        &*RE
    }};
}

mod coverage;
mod media;
mod parse;
mod plan;
mod subscription;
pub use coverage::*;
pub use media::*;
pub use parse::*;
pub use plan::*;
pub use subscription::*;

#[derive(Debug, PartialEq, Eq)]
pub struct Error(pub &'static str);
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for Error {}
impl From<fancy_regex::Error> for Error {
    fn from(_: fancy_regex::Error) -> Self {
        Self("pattern_limit")
    }
}
pub type Result<T> = std::result::Result<T, Error>;

pub const MAX_NAME_BYTES: usize = 4096;
pub const MAX_BATCH: usize = 512;
