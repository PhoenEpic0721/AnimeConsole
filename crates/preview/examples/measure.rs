//! Developer-only warm parser timing. Take the same titles over stdin as checks/measure.py.
#![forbid(unsafe_code)]
use anime_domain::parse;
use std::{
    hint::black_box,
    io::{self, BufRead},
    time::Instant,
};

fn pass(names: &[String]) -> u64 {
    let mut sum = 0;
    for name in names {
        let p = black_box(parse(black_box(name)).unwrap());
        sum += u64::from(p.episode.unwrap_or(0)) * 1000 + u64::from(p.version);
    }
    sum
}
fn main() {
    // Line 1 warms all patterns. Each following line triggers one timed pass.
    let mut lines = io::stdin().lock().lines();
    let names: Vec<String> = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
    let checksum = pass(&names);
    println!("{checksum}");
    for row in lines {
        assert_eq!(row.unwrap(), "go");
        let start = Instant::now();
        let sum = pass(&names);
        let elapsed = start.elapsed().as_nanos();
        assert_eq!(sum, checksum);
        println!("{elapsed}");
    }
}
