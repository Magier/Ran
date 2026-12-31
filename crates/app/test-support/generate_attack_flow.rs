//! Explicit fixture generation for external validators. Normal tests never write files.
mod fixtures;

#[tokio::main]
async fn main() {
    let dir = std::path::PathBuf::from(std::env::args_os().nth(1).expect("output directory"));
    let attempts = fixtures::attempts();
    for (name, app, query) in [
        ("detection", attempts.clone(), ""),
        ("redacted-commands", attempts, "?profile=redacted-commands"),
        (
            "timeline",
            fixtures::timeline(),
            "?profile=redacted-commands",
        ),
        ("aliases", fixtures::aliases(), "?profile=detection"),
    ] {
        let data = fixtures::get(&app, query, 200).await;
        std::fs::write(dir.join(format!("{name}.af.json")), data).unwrap();
    }
}
