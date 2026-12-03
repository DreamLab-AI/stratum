//! Review round 2, finding B4: the keystore is created with mode exactly
//! `0600` whatever the process umask.
//!
//! The umask is process-wide, so this file holds a single test and runs as
//! its own test binary; no other test can observe the changed mask.

use std::fs;
use std::os::unix::fs::PermissionsExt as _;

use rustix::fs::Mode;
use stratum_signer::{NodeSigner, KEYSTORE_FILE_NAME};

#[test]
fn keystore_mode_is_0600_under_restrictive_umasks() {
    for mask in [0o400, 0o200, 0o777] {
        // Create the directory under the normal mask, so only the keystore
        // creation sees the restrictive one.
        let dir = tempfile::tempdir().expect("tempdir");
        let previous = rustix::process::umask(Mode::from_raw_mode(mask));
        let created = NodeSigner::create_or_load(dir.path()).map(|signer| signer.node_did());
        rustix::process::umask(previous);

        let did = created.unwrap_or_else(|err| panic!("umask {mask:o}: create failed: {err:?}"));
        let mode = fs::symlink_metadata(dir.path().join(KEYSTORE_FILE_NAME))
            .expect("stat keystore")
            .permissions()
            .mode()
            & 0o7777;
        assert_eq!(mode, 0o600, "umask {mask:o}: keystore mode");
        let reloaded = NodeSigner::load_expecting(dir.path(), &did)
            .unwrap_or_else(|err| panic!("umask {mask:o}: reload failed: {err:?}"));
        assert_eq!(reloaded.node_did(), did, "umask {mask:o}: same key");
    }
}
