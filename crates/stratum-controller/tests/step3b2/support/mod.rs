//! Shared support for the Step 3b-2 controller tests (wave 0).
//!
//! [`WorkNode`] is a bound node with pods **and work**: the Step 2 harness's
//! volume, in-process signer and stand-in pod server, a
//! [`ScriptedRunner`] on the node's `--runner-socket`, and `proxy.sock`
//! bound in its own directory. Its clock is the controller's
//! [`ManualClock`](stratum_controller::ManualClock) (`node.clock`), which
//! also drives every interval the controller measures with
//! `Clock::monotonic`. It does not drive `MonoNanos::now()` (the runner's
//! `not_after` clock), which is the real monotonic clock.
//!
//! ```ignore
//! let work = WorkNode::start();
//! crate::common::active(&work.node, &crate::common::tenant_a());
//! work.runner.add_image(image, Vec::new());
//! let mut proxy = work.scripted_proxy(1);
//! let view = proxy.poll(0);
//! work.node.clock.advance(300);
//! ```

use std::future::Future;
use std::path::{Path, PathBuf};

use stratum_controller::{PodOptions, ServeOptions, WorkOptions, PROXY_SOCKET_NAME};
use stratum_work_wire::testing::{ScriptedProxy, ScriptedRunner};
use stratum_work_wire::BootId;

use crate::common::{bind, Node, PodStandIn, Start, Volume};

/// The runner socket of `volume`'s node.
pub(crate) fn runner_socket(volume: &Volume) -> PathBuf {
    volume.dir.path().join("runner").join("runner.sock")
}

/// The proxy socket directory of `volume`'s node.
pub(crate) fn proxy_dir(volume: &Volume) -> PathBuf {
    volume.dir.path().join("proxy")
}

/// The work settings of `volume`'s node.
pub(crate) fn work_options(volume: &Volume) -> WorkOptions {
    WorkOptions::new(runner_socket(volume), proxy_dir(volume))
}

/// The pod settings of a node with work on `volume`, its pod server at
/// `upstream`.
pub(crate) fn pods_with_work(volume: &Volume, upstream: String) -> PodOptions {
    PodOptions::new(&volume.run, &volume.control, upstream, &volume.pods)
        .with_work(work_options(volume))
}

/// Runs `future` to completion on a fresh current-thread runtime, for the
/// controller's async diagnostics (`ServerHandle::runner_info`) from a
/// synchronous test.
pub(crate) fn block_on<F: Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime")
        .block_on(future)
}

/// A bound node with pods and work, and its scripted runner.
///
/// Fields drop in order: the node stops first, then the runner, the pod
/// stand-in, and the volume (and its temporary directory) last.
pub(crate) struct WorkNode {
    /// The running node.
    pub(crate) node: Node,
    /// The scripted runner on the node's runner socket, answering for the
    /// node's DID.
    pub(crate) runner: ScriptedRunner,
    /// The stand-in pod server.
    pub(crate) pod: PodStandIn,
    /// The node's volumes and in-process signer.
    pub(crate) volume: Volume,
}

impl WorkNode {
    /// A fresh volume, pod stand-in, scripted runner, and a bound node with
    /// work.
    pub(crate) fn start() -> Self {
        Self::start_with(|options| options)
    }

    /// As [`start`](Self::start), with `tune` applied to the node's options
    /// after the pod and work settings.
    pub(crate) fn start_with(tune: impl FnOnce(ServeOptions) -> ServeOptions) -> Self {
        let volume = Volume::new();
        let pod = PodStandIn::start(volume.pods.clone());
        let pods = pods_with_work(&volume, pod.upstream());
        let node = Start::new(&volume, &pod)
            .tune(move |options| tune(options.with_pods(pods)))
            .run();
        bind(&node, &volume, &[]);
        let socket = runner_socket(&volume);
        std::fs::create_dir_all(socket.parent().expect("runner directory"))
            .expect("create the runner directory");
        let runner = ScriptedRunner::start(&socket, node.did).expect("start the scripted runner");
        Self {
            node,
            runner,
            pod,
            volume,
        }
    }

    /// The node's `proxy.sock`.
    pub(crate) fn proxy_socket(&self) -> PathBuf {
        proxy_dir(&self.volume).join(PROXY_SOCKET_NAME)
    }

    /// A scripted proxy on `proxy.sock` whose boot identifier is 16 bytes
    /// of `boot`.
    pub(crate) fn scripted_proxy(&self, boot: u8) -> ScriptedProxy {
        ScriptedProxy::new(self.proxy_socket(), BootId::from_bytes([boot; 16]))
    }

    /// The runner socket.
    pub(crate) fn runner_socket(&self) -> &Path {
        self.runner.socket()
    }
}
