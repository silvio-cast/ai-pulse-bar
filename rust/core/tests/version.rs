//! Uma versão só: Cargo (workspace) = package.json = package-lock.json.
use std::path::Path;

fn version_of(file: &str) -> String {
    let raw = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(file)).unwrap();
    serde_json::from_str::<serde_json::Value>(&raw).unwrap()["version"].as_str().unwrap().to_string()
}

#[test]
fn versao_do_cargo_igual_a_do_npm() {
    assert_eq!(version_of("package.json"), env!("CARGO_PKG_VERSION"));
    assert_eq!(version_of("package-lock.json"), env!("CARGO_PKG_VERSION"));
}
