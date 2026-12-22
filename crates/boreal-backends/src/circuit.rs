// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! 3-state circuit breaker (`Closed -> Open -> HalfOpen`) with per-backend & per-remote
//! failure isolation, configurable timeouts, and cooldown windows.

use crate::traits::BackendHealth;
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use thiserror::Error;

/// Configuration knobs for a `CircuitBreaker`.
#[derive(Debug, Clone, Copy)]
pub struct CircuitConfig {
    /// Consecutive failures needed to trip from `Closed` to `Open`.
    pub failure_threshold: u32,
    /// Duration the breaker remains `Open` before transitioning to `HalfOpen`.
    pub cooldown: Duration,
    /// Maximum time allowed for a single guarded operation before treating it as a timeout failure.
    pub call_timeout: Duration,
    /// Consecutive successful probe calls in `HalfOpen` required to return to `Closed`.
    pub half_open_success_threshold: u32,
}

impl Default for CircuitConfig {
    fn default() -> Self {
        Self {
            failure_threshold: 3,
            cooldown: Duration::from_secs(30),
            call_timeout: Duration::from_secs(20),
            half_open_success_threshold: 1,
        }
    }
}

/// Observable 3-state FSM for a circuit breaker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CircuitState {
    Closed {
        consecutive_failures: u32,
    },
    Open {
        retry_after: Duration,
        last_error: String,
    },
    HalfOpen {
        probe_in_flight: bool,
        consecutive_successes: u32,
    },
}

#[derive(Debug)]
enum InnerState {
    Closed {
        consecutive_failures: u32,
    },
    Open {
        opened_at: Instant,
        last_error: String,
    },
    HalfOpen {
        probe_in_flight: bool,
        consecutive_successes: u32,
    },
}

/// Errors returned by `CircuitBreaker::call`.
#[derive(Debug, Error)]
pub enum CircuitError<E> {
    #[error("circuit breaker '{scope}' is open (retry in {retry_after_secs}s): {last_error}")]
    Open {
        scope: String,
        retry_after_secs: u64,
        last_error: String,
    },
    #[error("circuit breaker '{scope}' timed out after {timeout_ms}ms")]
    Timeout { scope: String, timeout_ms: u64 },
    #[error(transparent)]
    Inner(E),
}

/// Thread-safe 3-state circuit breaker protecting a single backend or remote scope.
#[derive(Debug, Clone)]
pub struct CircuitBreaker {
    scope: String,
    config: CircuitConfig,
    state: Arc<Mutex<InnerState>>,
}

impl CircuitBreaker {
    pub fn new(scope: impl Into<String>, config: CircuitConfig) -> Self {
        Self {
            scope: scope.into(),
            config,
            state: Arc::new(Mutex::new(InnerState::Closed {
                consecutive_failures: 0,
            })),
        }
    }

    pub fn scope(&self) -> &str {
        &self.scope
    }

    pub fn config(&self) -> CircuitConfig {
        self.config
    }

    /// Inspect current breaker state (evaluating cooldown expiry against `Instant::now()`).
    pub fn state(&self) -> CircuitState {
        self.state_at(Instant::now())
    }

    fn state_at(&self, now: Instant) -> CircuitState {
        let guard = self.state.lock().expect("circuit breaker mutex poisoned");
        match &*guard {
            InnerState::Closed {
                consecutive_failures,
            } => CircuitState::Closed {
                consecutive_failures: *consecutive_failures,
            },
            InnerState::Open {
                opened_at,
                last_error,
            } => {
                let elapsed = now.saturating_duration_since(*opened_at);
                if elapsed >= self.config.cooldown {
                    CircuitState::HalfOpen {
                        probe_in_flight: false,
                        consecutive_successes: 0,
                    }
                } else {
                    CircuitState::Open {
                        retry_after: self.config.cooldown.saturating_sub(elapsed),
                        last_error: last_error.clone(),
                    }
                }
            }
            InnerState::HalfOpen {
                probe_in_flight,
                consecutive_successes,
            } => CircuitState::HalfOpen {
                probe_in_flight: *probe_in_flight,
                consecutive_successes: *consecutive_successes,
            },
        }
    }

    /// Translate the breaker state into `BackendHealth`.
    pub fn health(&self) -> BackendHealth {
        match self.state() {
            CircuitState::Closed {
                consecutive_failures: 0,
            } => BackendHealth::Healthy,
            CircuitState::Closed {
                consecutive_failures,
            } => BackendHealth::Degraded {
                reason: format!(
                    "{} experienced {consecutive_failures} recent failure(s)",
                    self.scope
                ),
            },
            CircuitState::Open {
                retry_after,
                last_error,
            } => BackendHealth::OpenCircuit {
                retry_after_secs: retry_after.as_secs().max(1),
                last_error,
            },
            CircuitState::HalfOpen { .. } => BackendHealth::Degraded {
                reason: format!("{} is half-open (probing recovery)", self.scope),
            },
        }
    }

    /// Attempt to admit a single operation.
    pub fn try_acquire(&self) -> Result<(), (u64, String)> {
        self.try_acquire_at(Instant::now())
    }

    fn try_acquire_at(&self, now: Instant) -> Result<(), (u64, String)> {
        let mut guard = self.state.lock().expect("circuit breaker mutex poisoned");
        match &mut *guard {
            InnerState::Closed { .. } => Ok(()),
            InnerState::Open {
                opened_at,
                last_error,
            } => {
                let elapsed = now.saturating_duration_since(*opened_at);
                if elapsed >= self.config.cooldown {
                    *guard = InnerState::HalfOpen {
                        probe_in_flight: true,
                        consecutive_successes: 0,
                    };
                    Ok(())
                } else {
                    let retry = self
                        .config
                        .cooldown
                        .saturating_sub(elapsed)
                        .as_secs()
                        .max(1);
                    Err((retry, last_error.clone()))
                }
            }
            InnerState::HalfOpen {
                probe_in_flight, ..
            } => {
                if *probe_in_flight {
                    Err((1, "recovery probe already in flight".to_string()))
                } else {
                    *probe_in_flight = true;
                    Ok(())
                }
            }
        }
    }

    /// Record a successful call, closing a `HalfOpen` circuit once threshold is met.
    pub fn record_success(&self) {
        let mut guard = self.state.lock().expect("circuit breaker mutex poisoned");
        match &mut *guard {
            InnerState::Closed {
                consecutive_failures,
            } => {
                *consecutive_failures = 0;
            }
            InnerState::HalfOpen {
                probe_in_flight,
                consecutive_successes,
            } => {
                *probe_in_flight = false;
                *consecutive_successes += 1;
                if *consecutive_successes >= self.config.half_open_success_threshold.max(1) {
                    *guard = InnerState::Closed {
                        consecutive_failures: 0,
                    };
                }
            }
            InnerState::Open { .. } => {
                *guard = InnerState::Closed {
                    consecutive_failures: 0,
                };
            }
        }
    }

    /// Record a failure, tripping `Closed` once threshold is reached or re-opening `HalfOpen`.
    pub fn record_failure(&self, error_msg: impl Into<String>) {
        self.record_failure_at(Instant::now(), error_msg);
    }

    fn record_failure_at(&self, now: Instant, error_msg: impl Into<String>) {
        let err = error_msg.into();
        let mut guard = self.state.lock().expect("circuit breaker mutex poisoned");
        match &mut *guard {
            InnerState::Closed {
                consecutive_failures,
            } => {
                *consecutive_failures += 1;
                if *consecutive_failures >= self.config.failure_threshold.max(1) {
                    *guard = InnerState::Open {
                        opened_at: now,
                        last_error: err,
                    };
                }
            }
            InnerState::HalfOpen { .. } | InnerState::Open { .. } => {
                *guard = InnerState::Open {
                    opened_at: now,
                    last_error: err,
                };
            }
        }
    }

    /// Manually reset the breaker back to `Closed`.
    pub fn reset(&self) {
        let mut guard = self.state.lock().expect("circuit breaker mutex poisoned");
        *guard = InnerState::Closed {
            consecutive_failures: 0,
        };
    }

    /// Execute an async fallible operation under timeout and circuit-breaker accounting.
    pub async fn call<T, E, F, Fut>(&self, op: F) -> Result<T, CircuitError<E>>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T, E>>,
        E: std::fmt::Display,
    {
        if let Err((retry_after_secs, last_error)) = self.try_acquire() {
            return Err(CircuitError::Open {
                scope: self.scope.clone(),
                retry_after_secs,
                last_error,
            });
        }

        // Guard against caller cancellation leaving `probe_in_flight` stuck in `HalfOpen`.
        struct InFlightDropGuard<'a> {
            breaker: &'a CircuitBreaker,
            settled: bool,
        }
        impl Drop for InFlightDropGuard<'_> {
            fn drop(&mut self) {
                if !self.settled {
                    let mut guard = self
                        .breaker
                        .state
                        .lock()
                        .expect("circuit breaker mutex poisoned");
                    if let InnerState::HalfOpen {
                        probe_in_flight, ..
                    } = &mut *guard
                    {
                        *probe_in_flight = false;
                    }
                }
            }
        }

        let mut drop_guard = InFlightDropGuard {
            breaker: self,
            settled: false,
        };

        let result = tokio::time::timeout(self.config.call_timeout, op()).await;
        drop_guard.settled = true;

        match result {
            Ok(Ok(val)) => {
                self.record_success();
                Ok(val)
            }
            Ok(Err(err)) => {
                self.record_failure(err.to_string());
                Err(CircuitError::Inner(err))
            }
            Err(_) => {
                let timeout_ms = self.config.call_timeout.as_millis() as u64;
                self.record_failure(format!("timed out after {timeout_ms}ms"));
                Err(CircuitError::Timeout {
                    scope: self.scope.clone(),
                    timeout_ms,
                })
            }
        }
    }
}

/// Registry isolating failures per `(backend_id, optional_remote_id)`.
#[derive(Debug, Clone)]
pub struct CircuitRegistry {
    default_config: CircuitConfig,
    breakers: Arc<Mutex<HashMap<String, CircuitBreaker>>>,
}

impl CircuitRegistry {
    pub fn new(default_config: CircuitConfig) -> Self {
        Self {
            default_config,
            breakers: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn for_backend(&self, backend_id: &str) -> CircuitBreaker {
        self.get_or_create(backend_id, self.default_config)
    }

    pub fn for_remote(&self, backend_id: &str, remote_id: &str) -> CircuitBreaker {
        let key = format!("{backend_id}::{remote_id}");
        self.get_or_create(&key, self.default_config)
    }

    pub fn get_or_create(&self, key: &str, config: CircuitConfig) -> CircuitBreaker {
        let mut map = self.breakers.lock().expect("circuit registry poisoned");
        map.entry(key.to_string())
            .or_insert_with(|| CircuitBreaker::new(key.to_string(), config))
            .clone()
    }

    pub fn snapshot_health(&self) -> HashMap<String, BackendHealth> {
        let map = self.breakers.lock().expect("circuit registry poisoned");
        map.iter().map(|(k, b)| (k.clone(), b.health())).collect()
    }
}

impl Default for CircuitRegistry {
    fn default() -> Self {
        Self::new(CircuitConfig::default())
    }
}

/// Generic wrapper placing a backend behind a backend-wide and per-remote circuit breaker.
#[derive(Debug, Clone)]
pub struct GuardedBackend<T> {
    inner: T,
    backend_breaker: CircuitBreaker,
    registry: CircuitRegistry,
}

impl<T> GuardedBackend<T> {
    pub fn new(inner: T, scope: impl Into<String>, config: CircuitConfig) -> Self {
        let scope = scope.into();
        let registry = CircuitRegistry::new(config);
        let backend_breaker = registry.for_backend(&scope);
        Self {
            inner,
            backend_breaker,
            registry,
        }
    }

    pub fn inner(&self) -> &T {
        &self.inner
    }

    pub fn breaker(&self) -> &CircuitBreaker {
        &self.backend_breaker
    }

    pub fn remote_breaker(&self, remote_id: &str) -> CircuitBreaker {
        self.registry
            .for_remote(self.backend_breaker.scope(), remote_id)
    }

    pub fn health(&self) -> BackendHealth {
        self.backend_breaker.health()
    }

    pub async fn call<R, E, F, Fut>(&self, op: F) -> Result<R, CircuitError<E>>
    where
        F: FnOnce(&T) -> Fut,
        Fut: Future<Output = Result<R, E>>,
        E: std::fmt::Display,
    {
        self.backend_breaker.call(|| op(&self.inner)).await
    }

    pub async fn call_remote<R, E, F, Fut>(
        &self,
        remote_id: &str,
        op: F,
    ) -> Result<R, CircuitError<E>>
    where
        F: FnOnce(&T) -> Fut,
        Fut: Future<Output = Result<R, E>>,
        E: std::fmt::Display,
    {
        let breaker = self.remote_breaker(remote_id);
        breaker.call(|| op(&self.inner)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn transitions_closed_open_half_open_closed() {
        let cfg = CircuitConfig {
            failure_threshold: 2,
            cooldown: Duration::from_millis(60),
            call_timeout: Duration::from_millis(200),
            half_open_success_threshold: 1,
        };
        let breaker = CircuitBreaker::new("dnf5", cfg);
        assert!(matches!(
            breaker.state(),
            CircuitState::Closed {
                consecutive_failures: 0
            }
        ));

        let err1: Result<(), CircuitError<&str>> = breaker.call(|| async { Err("boom-1") }).await;
        assert!(matches!(err1, Err(CircuitError::Inner("boom-1"))));
        assert!(matches!(
            breaker.state(),
            CircuitState::Closed {
                consecutive_failures: 1
            }
        ));

        let err2: Result<(), CircuitError<&str>> = breaker.call(|| async { Err("boom-2") }).await;
        assert!(matches!(err2, Err(CircuitError::Inner("boom-2"))));
        assert!(matches!(breaker.state(), CircuitState::Open { .. }));

        // Fast-fail while Open
        let rejected: Result<(), CircuitError<&str>> = breaker.call(|| async { Ok(()) }).await;
        assert!(matches!(rejected, Err(CircuitError::Open { .. })));

        // Wait for cooldown -> HalfOpen -> probe succeeds -> Closed
        tokio::time::sleep(Duration::from_millis(75)).await;
        assert!(matches!(
            breaker.state(),
            CircuitState::HalfOpen {
                probe_in_flight: false,
                ..
            }
        ));

        let ok: Result<u32, CircuitError<&str>> = breaker.call(|| async { Ok(42) }).await;
        assert_eq!(ok.unwrap(), 42);
        assert_eq!(breaker.health(), BackendHealth::Healthy);
    }

    #[tokio::test]
    async fn half_open_failure_reopens_and_timeout_trips() {
        let cfg = CircuitConfig {
            failure_threshold: 1,
            cooldown: Duration::from_millis(40),
            call_timeout: Duration::from_millis(30),
            half_open_success_threshold: 1,
        };
        let breaker = CircuitBreaker::new("copr-bad", cfg);

        // Timeout trips Closed -> Open
        let res: Result<(), CircuitError<&str>> = breaker
            .call(|| async {
                tokio::time::sleep(Duration::from_millis(120)).await;
                Ok(())
            })
            .await;
        assert!(matches!(res, Err(CircuitError::Timeout { .. })));
        assert!(matches!(breaker.state(), CircuitState::Open { .. }));

        // Wait cooldown -> HalfOpen -> failed probe re-opens immediately
        tokio::time::sleep(Duration::from_millis(55)).await;
        let res2: Result<(), CircuitError<&str>> =
            breaker.call(|| async { Err("still-broken") }).await;
        assert!(matches!(res2, Err(CircuitError::Inner("still-broken"))));
        assert!(matches!(breaker.state(), CircuitState::Open { .. }));
    }

    #[tokio::test]
    async fn per_remote_isolation_keeps_healthy_remotes_open() {
        let cfg = CircuitConfig {
            failure_threshold: 1,
            cooldown: Duration::from_secs(30),
            call_timeout: Duration::from_secs(1),
            half_open_success_threshold: 1,
        };
        let guarded = GuardedBackend::new("flatpak-stub", "flatpak", cfg);

        let _: Result<(), CircuitError<&str>> = guarded
            .call_remote("broken-remote", |_| async { Err("dns fail") })
            .await;
        assert!(matches!(
            guarded.remote_breaker("broken-remote").state(),
            CircuitState::Open { .. }
        ));

        // Healthy remote and backend itself remain unaffected
        let ok: Result<&str, CircuitError<&str>> = guarded
            .call_remote("flathub", |b| {
                let s = *b;
                async move { Ok(s) }
            })
            .await;
        assert_eq!(ok.unwrap(), "flatpak-stub");
        assert_eq!(guarded.health(), BackendHealth::Healthy);
    }
}
