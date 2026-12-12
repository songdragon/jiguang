#[test]
fn public_structure() {
    let report = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/workspace/report.rs");
    let root = std::fs::read_to_string(&report).expect("read the current report module");
    assert!(
        root.lines().any(|line| line.trim() == "mod repository;")
            && report.with_extension("").join("repository.rs").is_file(),
        "public-structure: the report must declare its private repository module"
    );
}
