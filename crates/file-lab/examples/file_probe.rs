#![forbid(unsafe_code)]
use anime_file_lab::{Action, Error, Stop, Ticket, execute, prepare};
use serde_json::{Value, json};
fn run() -> Result<Value, Error> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [op] if op == "prepare" => Ok(json!(prepare()?)),
        [key, slot, digest, action, fault] if key == "confirm-lab" => {
            let a = match action.as_str() {
                "publish" => Action::Publish,
                "retire" => Action::Retire,
                "restore" => Action::Restore,
                "rollback" => Action::Rollback,
                _ => return Err(Error::Conflict),
            };
            let stop = match fault.as_str() {
                "intent" => Stop::AfterIntent,
                "video" => Stop::AfterVideo,
                "nfo" => Stop::AfterNfo,
                "finish" => Stop::Never,
                _ => return Err(Error::Conflict),
            };
            let t = Ticket {
                slot: slot.clone(),
                digest: digest.clone(),
            };
            Ok(json!(execute(&t, a, true, stop)?))
        }
        _ => Err(Error::Conflict),
    }
}
fn main() {
    match run() {
        Ok(data) => println!(
            "{}",
            json!({"version":env!("CARGO_PKG_VERSION"),"pid":std::process::id(),"result":data})
        ),
        Err(Error::Interrupted) => std::process::exit(75),
        Err(e) => {
            eprintln!("{e:?}");
            std::process::exit(2)
        }
    }
}
