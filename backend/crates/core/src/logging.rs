//! Log output: plain text by default (each request line carries `request{correlationId=…}`, the
//! equivalent of Spring's `[correlationId=…]` pattern), or one JSON object per line with
//! `JANUS_LOG_FORMAT=json` (the correlation id is then a field of the `request` span).

use std::io::IsTerminal;

use tracing_subscriber::EnvFilter;

use crate::config::LoggingConfig;

pub fn init(config: &LoggingConfig) {
    let filter = EnvFilter::try_new(&config.filter).unwrap_or_else(|_| EnvFilter::new("info"));
    // Colour only for a person at a terminal: in the host journal, escape codes are noise that
    // breaks every `grep` and `journalctl --grep` an incident is investigated with.
    let ansi = std::io::stdout().is_terminal();
    let builder = tracing_subscriber::fmt().with_env_filter(filter).with_target(true).with_ansi(ansi);
    let result = if config.json {
        builder.json().with_current_span(true).with_span_list(false).try_init()
    } else {
        builder.try_init()
    };
    if result.is_err() {
        // Already initialised (tests).
    }
}
