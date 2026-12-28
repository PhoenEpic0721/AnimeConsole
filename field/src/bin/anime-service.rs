//! Non-interactive companion to the Tauri shell. Arguments never contain credentials.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
use anime_field::production::{Fault, maintenance};
use serde_json::json;
fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let result = maintenance(&args);
    let (code, report) = match result {
        Ok(v) => {
            let good = v
                .get("ok")
                .or_else(|| v.get("verified"))
                .and_then(|x| x.as_bool())
                .unwrap_or(true)
                && !matches!(v["state"].as_str(), Some("failed" | "review" | "running"));
            (if good { 0 } else { 1 }, v)
        }
        Err(Fault(code)) => (
            if code == "busy" { 10 } else { 2 },
            json!({"ok":false,"code":code}),
        ),
    };
    println!("{report}");
    std::process::exit(code)
}
