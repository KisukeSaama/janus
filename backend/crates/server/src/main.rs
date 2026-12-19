use std::process::ExitCode;

fn main() -> ExitCode {
    // `janus healthcheck` is the image's HEALTHCHECK: the runtime image has no shell or HTTP client.
    if std::env::args().nth(1).as_deref() == Some("healthcheck") {
        return janus_server::healthcheck::run();
    }
    serve()
}

#[tokio::main]
async fn serve() -> ExitCode {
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
