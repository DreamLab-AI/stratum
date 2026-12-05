//! The controller's handle on `runner.sock` (Step 3b-2).
//!
//! [`RunnerHandle`] wraps `stratum-work-wire`'s blocking
//! [`RunnerClient`](stratum_work_wire::runner::RunnerClient) for use from
//! async code, the same way the signer bridge is used today: each call runs
//! on a blocking thread through [`tokio::task::spawn_blocking`], so no
//! async worker thread ever waits on the socket. Code that already runs on
//! a blocking thread (a handler inside `api::blocking`, a store section)
//! calls [`RunnerHandle::blocking`] and uses the client directly.
//!
//! An unreachable runner is never evidence that work stopped: a caller that
//! gets [`RunnerError::is_unreachable`] keeps the part at `stopping`.

#![allow(
    dead_code,
    reason = "wave-1 engineers E and F call these; remove once they do (Step 3b-2 wave 1)"
)]

use std::path::Path;
use std::sync::Arc;

use stratum_node_core::{DidNostr, ImageId};
use stratum_work_wire::lease::LeaseId;
use stratum_work_wire::runner::{
    ClientError, ContainerList, CreateRequest, Created, ImageFacts, Info, OwnerStopped,
    RunnerClient, Stopped,
};

/// Why a call to the runner failed (see [`ServerHandle::runner_info`](crate::ServerHandle::runner_info)).
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum RunnerError {
    /// The runner refused, could not be reached, or answered malformed.
    #[error("runner call failed: {0}")]
    Client(#[from] ClientError),
    /// The blocking task carrying the call was cancelled or panicked; the
    /// call's outcome is unknown.
    #[error("runner call interrupted")]
    Interrupted,
}

impl RunnerError {
    /// Whether the runner could not be reached (or the call's outcome is
    /// unknown). Such a failure is never evidence that work stopped.
    pub fn is_unreachable(&self) -> bool {
        matches!(
            self,
            Self::Client(ClientError::Io(_) | ClientError::Protocol) | Self::Interrupted
        )
    }

    /// The runner's refusal code (`error.code`), when it refused.
    pub fn code(&self) -> Option<&str> {
        match self {
            Self::Client(err) => err.code(),
            Self::Interrupted => None,
        }
    }
}

/// A cheap, cloneable handle on the runner socket.
#[derive(Debug, Clone)]
pub(crate) struct RunnerHandle {
    client: Arc<RunnerClient>,
}

impl RunnerHandle {
    /// A handle on the runner socket at `socket`, with the wire crate's
    /// default per-call timeout (10 s).
    pub(crate) fn new(socket: &Path) -> Self {
        Self {
            client: Arc::new(RunnerClient::new(socket)),
        }
    }

    /// The socket path.
    pub(crate) fn socket(&self) -> &Path {
        self.client.socket()
    }

    /// The blocking client, for code already on a blocking thread. Never
    /// call it from an async task.
    pub(crate) fn blocking(&self) -> &RunnerClient {
        &self.client
    }

    /// Runs `call` with the blocking client on a blocking thread.
    ///
    /// # Errors
    ///
    /// What `call` returns, or [`RunnerError::Interrupted`] when the
    /// blocking task did not complete.
    pub(crate) async fn call<T, F>(&self, call: F) -> Result<T, RunnerError>
    where
        T: Send + 'static,
        F: FnOnce(&RunnerClient) -> Result<T, ClientError> + Send + 'static,
    {
        let client = Arc::clone(&self.client);
        match tokio::task::spawn_blocking(move || call(&client)).await {
            Ok(result) => result.map_err(RunnerError::Client),
            Err(_) => Err(RunnerError::Interrupted),
        }
    }

    /// `GET /v1/info`.
    ///
    /// # Errors
    ///
    /// [`RunnerError`] when the call fails.
    pub(crate) async fn info(&self) -> Result<Info, RunnerError> {
        self.call(RunnerClient::info).await
    }

    /// `GET /v1/images/{image_id}`; `Ok(None)` when the image is absent.
    ///
    /// # Errors
    ///
    /// [`RunnerError`] when the call fails.
    pub(crate) async fn image(&self, image: ImageId) -> Result<Option<ImageFacts>, RunnerError> {
        self.call(move |client| client.image(&image)).await
    }

    /// `POST /v1/containers`. The request (and its lease secret) moves to
    /// the blocking thread and is dropped there after sending.
    ///
    /// # Errors
    ///
    /// [`RunnerError`] when the call fails; an unreachable runner or an
    /// interrupted call leaves the create's outcome unknown.
    pub(crate) async fn create(&self, request: CreateRequest) -> Result<Created, RunnerError> {
        self.call(move |client| client.create(&request)).await
    }

    /// `POST /v1/containers/{lease}/stop`.
    ///
    /// # Errors
    ///
    /// [`RunnerError`] when the call fails.
    pub(crate) async fn stop(&self, lease: LeaseId) -> Result<Stopped, RunnerError> {
        self.call(move |client| client.stop(&lease)).await
    }

    /// `POST /v1/owners/{pk}/stop`.
    ///
    /// # Errors
    ///
    /// [`RunnerError`] when the call fails.
    pub(crate) async fn stop_owner(&self, owner: DidNostr) -> Result<OwnerStopped, RunnerError> {
        self.call(move |client| client.stop_owner(&owner)).await
    }

    /// `GET /v1/containers[?owner=<hex>]`.
    ///
    /// # Errors
    ///
    /// [`RunnerError`] when the call fails.
    pub(crate) async fn containers(
        &self,
        owner: Option<DidNostr>,
    ) -> Result<ContainerList, RunnerError> {
        self.call(move |client| client.containers(owner.as_ref()))
            .await
    }

    /// `DELETE /v1/containers/{lease}`.
    ///
    /// # Errors
    ///
    /// [`RunnerError`] when the call fails.
    pub(crate) async fn remove(&self, lease: LeaseId) -> Result<(), RunnerError> {
        self.call(move |client| client.remove(&lease)).await
    }
}
