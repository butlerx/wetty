//! The Prometheus exporter, and the metrics only this server records.
//!
//! HTTP request metrics come from tower-telemetry's `HttpMetricsLayer`; this
//! module installs the exporter they record into, once per process.

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use metrics::{Unit, describe_gauge, gauge};
use metrics_exporter_prometheus::{Matcher, PrometheusBuilder, PrometheusHandle};
use tower_telemetry::metrics::{BODY_SIZE_BUCKETS, DURATION_BUCKETS, MetricNames};

/// Open terminal sessions. Prometheus: `wetty_connections`, as before.
pub const CONNECTIONS: &str = "wetty.connections";
const UPKEEP_INTERVAL: Duration = Duration::from_secs(5);

/// The installed exporter. A mutex, not a `OnceLock`, so two servers starting
/// at once can't both try to install a recorder.
static HANDLE: Mutex<Option<PrometheusHandle>> = Mutex::new(None);

/// Installs the exporter and starts the process and runtime samplers. A
/// second call returns the first call's handle, since a process has one recorder.
///
/// # Errors
/// [`metrics_exporter_prometheus::BuildError`] when the recorder can't be installed.
pub fn install() -> Result<PrometheusHandle, metrics_exporter_prometheus::BuildError> {
    let mut installed = HANDLE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(handle) = installed.as_ref() {
        return Ok(handle.clone());
    }
    let names = MetricNames::DEFAULT;
    let handle = names
        .durations()
        .into_iter()
        .try_fold(
            PrometheusBuilder::new().with_recommended_naming(true),
            |builder, name| {
                builder.set_buckets_for_metric(Matcher::Full(name.to_owned()), &DURATION_BUCKETS)
            },
        )
        .and_then(|builder| {
            names
                .body_sizes()
                .into_iter()
                .try_fold(builder, |builder, name| {
                    builder
                        .set_buckets_for_metric(Matcher::Full(name.to_owned()), &BODY_SIZE_BUCKETS)
                })
        })?
        .install_recorder()?;
    describe_gauge!(
        CONNECTIONS,
        Unit::Count,
        "number of active socket connections to wetty"
    );
    gauge!(CONNECTIONS).set(0);
    tower_telemetry::metrics::install_panic_counter("process.panics");
    // Detached on purpose: the samplers run for the life of the process.
    #[cfg(any(
        target_os = "linux",
        target_os = "macos",
        target_os = "windows",
        target_os = "freebsd",
        target_os = "openbsd"
    ))]
    let _process = tower_telemetry::metrics::export_process_metrics();
    let _runtime = tower_telemetry::metrics::export_runtime_metrics();
    tokio::spawn({
        let handle = handle.clone();
        async move {
            let mut ticker = tokio::time::interval(UPKEEP_INTERVAL);
            loop {
                ticker.tick().await;
                handle.run_upkeep();
            }
        }
    });
    *installed = Some(handle.clone());
    Ok(handle)
}

/// Counts an open session in [`CONNECTIONS`] until dropped, so a session that
/// ends any way, cancellation included, leaves the gauge right.
#[derive(Debug)]
pub struct ConnectionGuard(());

impl ConnectionGuard {
    #[must_use]
    pub fn new() -> Self {
        gauge!(CONNECTIONS).increment(1);
        Self(())
    }
}

impl Default for ConnectionGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        gauge!(CONNECTIONS).decrement(1);
    }
}
