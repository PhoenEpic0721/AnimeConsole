use anime_field::ownership::{Lease, resource_names, scheduler_names};
use serde_json::json;
use std::{
    io,
    path::{Path, PathBuf},
};

// Spawned by checks/p5_ownership.py using a fresh sandbox. An ordinary Cargo
// test run cannot acquire any of the old app's production locks.
#[test]
fn p5_worker() {
    let Some(request) = std::env::var_os("AC02_P5_LEASE_FIXTURE") else {
        return;
    };
    let request: serde_json::Value = serde_json::from_str(request.to_str().unwrap()).unwrap();
    let sandbox = PathBuf::from(request["sandbox"].as_str().unwrap());
    let suite = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join(".local/ownership-lab");
    assert_eq!(sandbox.parent(), Some(suite.as_path()));
    assert_eq!(sandbox.file_name().unwrap().len(), 32);
    let path = |name: &str| {
        assert!(
            name.chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
        );
        let result = sandbox.join(name);
        assert!(
            std::fs::canonicalize(&result)
                .unwrap()
                .starts_with(std::fs::canonicalize(&suite).unwrap())
        );
        result
    };
    let data = path(request["data"].as_str().unwrap());
    let other: Vec<_> = request["media"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| path(s.as_str().unwrap()))
        .collect();
    let media: Vec<_> = other.iter().map(PathBuf::as_path).collect();
    let all: Vec<_> = std::iter::once(data.as_path())
        .chain(media.iter().copied())
        .collect();
    let file = request["file"].as_str().map(path);
    let lease = Lease::try_take(
        &data,
        &media,
        file.as_deref(),
        request["scheduler"].as_bool().unwrap(),
    );
    match &lease {
        Ok(Some(l)) => println!(
            "AC02 {}",
            json!({"status":"held","abandoned":l.observed_abandonment(),"names":resource_names(&all).unwrap(),"modes":scheduler_names(&data).unwrap()})
        ),
        Ok(None) => println!("AC02 {}", json!({"status":"busy"})),
        Err(e) => println!(
            "AC02 {}",
            json!({"status":"error","kind":format!("{:?}", e.kind())})
        ),
    }
    if let Ok(Some(lease)) = lease {
        let mut message = String::new();
        io::stdin().read_line(&mut message).unwrap();
        drop(lease);
    }
}
