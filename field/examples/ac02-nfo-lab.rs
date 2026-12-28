//! Opt-in offline command harness. No paths, credentials or endpoints accepted.
#![forbid(unsafe_code)]
fn main() -> std::process::ExitCode {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match anime_field::run_lab(&args) {
        Ok(report) => {
            println!("{report}");
            std::process::ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("AC02 isolated operation refused: {e}");
            std::process::ExitCode::from(2)
        }
    }
}
