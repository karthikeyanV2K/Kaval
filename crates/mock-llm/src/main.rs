//! Standalone entry point for the mock LLM server.
//!
//! Run: `cargo run -p kaval-mock-llm -- [port]`

fn main() {
    let port: u16 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(kaval_mock_llm::DEFAULT_PORT);
    if let Err(e) = kaval_mock_llm::serve(port) {
        eprintln!("mock-llm: {e}");
        std::process::exit(1);
    }
}
