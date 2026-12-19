use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    match janus_server::run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            // Logging may not be up yet (a configuration error), so this goes to stderr directly.
            eprintln!("Janus failed to start: {err:#}");
            tracing::error!("Janus failed to start: {err:#}");
            ExitCode::FAILURE
        }
    }
}
