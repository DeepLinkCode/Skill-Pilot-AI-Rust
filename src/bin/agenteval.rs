//! Runs the mentor's deterministic evaluation suite against scratch PostgreSQL databases and
//! prints a scorecard. No LLM or API key is needed: model behaviour is scripted.
//!
//!     cargo run --bin agenteval                      # text scorecard
//!     cargo run --bin agenteval -- --md out.md       # also write a Markdown scorecard
//!
//! The database server comes from TEST_DATABASE_URL (default: the docker-compose db).

use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let md = args
        .iter()
        .position(|a| a == "--md")
        .and_then(|i| args.get(i + 1))
        .cloned();
    let results = match skillpilot::agenteval::run_all().await {
        Ok(r) => r,
        Err(e) => {
            eprintln!("agenteval: {e}");
            return ExitCode::from(2);
        }
    };
    let (text, failed) = skillpilot::agenteval::scorecard(&results);
    print!("{text}");
    if let Some(path) = md {
        if let Err(e) = std::fs::write(&path, skillpilot::agenteval::markdown(&results)) {
            eprintln!("agenteval: {e}");
            return ExitCode::from(2);
        }
    }
    if failed > 0 {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}
