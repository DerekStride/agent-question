fn main() {
    if let Err(error) = agent_question::cli::run() {
        eprintln!("agent-question: {error:#}");
        std::process::exit(1);
    }
}
