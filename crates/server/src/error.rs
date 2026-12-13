//! [`Error`]: what stops the server from starting or serving.

use crate::config::ConfigError;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error("couldn't listen on {address}")]
    Bind {
        address: String,
        #[source]
        source: std::io::Error,
    },
    #[error("couldn't load the SSL certificate and key")]
    Tls(#[source] std::io::Error),
    #[error("couldn't install the metrics recorder")]
    Metrics(#[from] metrics_exporter_prometheus::BuildError),
    #[error("the server stopped")]
    Serve(#[source] std::io::Error),
}
