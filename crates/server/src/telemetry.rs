//! Logging and traces: `tracing` to stdout, JSON in production, and
//! OpenTelemetry spans.
//!
//! Request spans always carry an OpenTelemetry context, so a `traceparent`
//! from a proxy is continued and every response returns one. Exporting the
//! spans is optional: it's on when the standard `OTEL_*` variables name an
//! OTLP endpoint ([`exports_traces`]), over HTTP/protobuf.

use std::sync::OnceLock;

use opentelemetry::trace::TracerProvider as _;
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::propagation::TraceContextPropagator;
use opentelemetry_sdk::trace::SdkTracerProvider;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;

/// The `service.name` traces carry unless `OTEL_SERVICE_NAME` or
/// `OTEL_RESOURCE_ATTRIBUTES` names one.
const SERVICE_NAME: &str = "wetty";

/// The tracer provider [`init`] installed, for [`flush`].
static PROVIDER: OnceLock<SdkTracerProvider> = OnceLock::new();

/// The CLI's log level, from winston's names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}

impl LogLevel {
    /// Maps a winston level: `http` is `info`, `verbose` is `debug`, `silly` is `trace`.
    #[must_use]
    pub fn from_winston(level: &str) -> Self {
        match level {
            "error" => Self::Error,
            "warn" => Self::Warn,
            "verbose" | "debug" => Self::Debug,
            "silly" => Self::Trace,
            _ => Self::Info,
        }
    }

    const fn directive(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warn => "warn",
            Self::Info => "info",
            Self::Debug => "debug",
            Self::Trace => "trace",
        }
    }
}

/// How log lines look.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    Json,
    Pretty,
}

/// What the `OTEL_*` variables ask for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Export {
    /// No exporter: spans stay in the process.
    None,
    /// OTLP over HTTP/protobuf, configured by the `OTEL_EXPORTER_OTLP_*`
    /// variables.
    Otlp,
    /// An `OTEL_TRACES_EXPORTER` this build doesn't have.
    Unsupported(String),
}

/// Decides from the environment whether to export traces. Exporting is off
/// unless an OTLP endpoint is set or `OTEL_TRACES_EXPORTER=otlp`;
/// `OTEL_TRACES_EXPORTER=none` and `OTEL_SDK_DISABLED=true` turn it off.
fn exports_traces(env: impl Fn(&str) -> Option<String>) -> Export {
    let set = |name: &str| env(name).is_some_and(|value| !value.trim().is_empty());
    if env("OTEL_SDK_DISABLED").is_some_and(|value| value.trim().eq_ignore_ascii_case("true")) {
        return Export::None;
    }
    match env("OTEL_TRACES_EXPORTER").map(|value| value.trim().to_ascii_lowercase()) {
        Some(value) if value == "none" => Export::None,
        Some(value) if value == "otlp" => Export::Otlp,
        Some(value) if !value.is_empty() => Export::Unsupported(value),
        _ if set("OTEL_EXPORTER_OTLP_ENDPOINT") || set("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT") => {
            Export::Otlp
        }
        _ => Export::None,
    }
}

/// `service.name` is `wetty` unless the environment names the service.
fn resource(env: impl Fn(&str) -> Option<String>) -> Resource {
    let named = env("OTEL_SERVICE_NAME").is_some_and(|name| !name.trim().is_empty())
        || env("OTEL_RESOURCE_ATTRIBUTES")
            .is_some_and(|attributes| attributes.contains("service.name="));
    let builder = Resource::builder();
    if named {
        builder.build()
    } else {
        builder.with_service_name(SERVICE_NAME).build()
    }
}

/// The tracer provider, with an OTLP exporter when the environment asks for
/// one, and what to log about it once logging is up.
fn tracer_provider() -> (SdkTracerProvider, Option<Result<String, String>>) {
    let env = |name: &str| std::env::var(name).ok();
    let builder = SdkTracerProvider::builder().with_resource(resource(env));
    match exports_traces(env) {
        Export::None => (builder.build(), None),
        Export::Unsupported(exporter) => (
            builder.build(),
            Some(Err(format!(
                "OTEL_TRACES_EXPORTER={exporter} isn't supported: use otlp or none"
            ))),
        ),
        Export::Otlp => match opentelemetry_otlp::SpanExporter::builder()
            .with_http()
            .build()
        {
            Ok(exporter) => (
                builder.with_batch_exporter(exporter).build(),
                Some(Ok("exporting traces over OTLP/HTTP".to_owned())),
            ),
            Err(error) => (
                builder.build(),
                Some(Err(format!(
                    "couldn't start the OTLP trace exporter: {error}"
                ))),
            ),
        },
    }
}

/// Starts logging and tracing, once per process; later calls change nothing.
/// `RUST_LOG` overrides `level`.
pub fn init(level: LogLevel, format: LogFormat) {
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(level.directive()));
    let (provider, export) = tracer_provider();
    let spans = tracing_opentelemetry::layer().with_tracer(provider.tracer(SERVICE_NAME));
    let registry = tracing_subscriber::registry().with(filter).with(spans);
    let installed = match format {
        LogFormat::Json => registry
            .with(tracing_subscriber::fmt::layer().json().flatten_event(true))
            .try_init(),
        LogFormat::Pretty => registry.with(tracing_subscriber::fmt::layer()).try_init(),
    };
    if installed.is_err() {
        return;
    }
    opentelemetry::global::set_text_map_propagator(TraceContextPropagator::new());
    let _ = PROVIDER.set(provider);
    match export {
        Some(Ok(message)) => tracing::info!("{message}"),
        Some(Err(message)) => tracing::warn!("{message}"),
        None => {}
    }
}

/// Sends the spans still waiting to be exported. Blocks until they're sent
/// or the exporter gives up.
pub fn flush() {
    if let Some(provider) = PROVIDER.get()
        && let Err(error) = provider.force_flush()
    {
        tracing::warn!(%error, "couldn't flush traces");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        |name| {
            vars.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_owned())
        }
    }

    #[test]
    fn traces_stay_in_the_process_unless_asked() {
        assert_eq!(exports_traces(env(&[])), Export::None);
        assert_eq!(
            exports_traces(env(&[("OTEL_EXPORTER_OTLP_ENDPOINT", " ")])),
            Export::None
        );
    }

    #[test]
    fn an_otlp_endpoint_turns_exporting_on() {
        for name in [
            "OTEL_EXPORTER_OTLP_ENDPOINT",
            "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
        ] {
            assert_eq!(
                exports_traces(env(&[(name, "http://collector:4318")])),
                Export::Otlp
            );
        }
        assert_eq!(
            exports_traces(env(&[("OTEL_TRACES_EXPORTER", "OTLP")])),
            Export::Otlp
        );
    }

    #[test]
    fn exporting_can_be_turned_off_or_asked_for_unsupported() {
        let endpoint = ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://collector:4318");
        assert_eq!(
            exports_traces(env(&[endpoint, ("OTEL_TRACES_EXPORTER", "none")])),
            Export::None
        );
        assert_eq!(
            exports_traces(env(&[endpoint, ("OTEL_SDK_DISABLED", "TRUE")])),
            Export::None
        );
        assert_eq!(
            exports_traces(env(&[("OTEL_TRACES_EXPORTER", "zipkin")])),
            Export::Unsupported("zipkin".into())
        );
    }

    #[test]
    fn the_service_is_wetty_unless_named() {
        let name = |resource: Resource| {
            resource
                .get(&opentelemetry::Key::new("service.name"))
                .map(|value| value.to_string())
        };
        assert_eq!(name(resource(env(&[]))).as_deref(), Some("wetty"));
        assert_ne!(
            name(resource(env(&[("OTEL_SERVICE_NAME", "jump-box")]))).as_deref(),
            Some("wetty")
        );
    }

    #[test]
    fn winston_levels_map_to_tracing_levels() {
        assert_eq!(LogLevel::from_winston("http"), LogLevel::Info);
        assert_eq!(LogLevel::from_winston("verbose"), LogLevel::Debug);
        assert_eq!(LogLevel::from_winston("silly"), LogLevel::Trace);
        assert_eq!(LogLevel::from_winston("nonsense"), LogLevel::Info);
    }
}
