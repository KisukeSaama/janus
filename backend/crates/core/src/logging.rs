//! Log output: plain text by default (each request line carries `request{correlationId=…}`, the
//! equivalent of Spring's `[correlationId=…]` pattern), or one JSON object per line with
//! `JANUS_LOG_FORMAT=json` (the correlation id is then a field of the `request` span).

use tracing_subscriber::EnvFilter;

use crate::config::LoggingConfig;

pub fn init(config: &LoggingConfig) {
    let filter = EnvFilter::try_new(&config.filter).unwrap_or_else(|_| EnvFilter::new("info"));
    let builder = tracing_subscriber::fmt().with_env_filter(filter).with_target(true);
    let result = if config.json {
        builder.json().with_current_span(true).with_span_list(false).try_init()
    } else {
        builder.try_init()
    };
    if result.is_err() {
        // Already initialised (tests).
    }
}
