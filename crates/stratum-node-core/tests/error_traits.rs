//! Every public error type is a thread-safe `'static` `std::error::Error`,
//! as the contract's crate rules require of library errors.

use stratum_node_core::{
    CheckClaimError, ParseClaimError, ParseDidError, ParseEventError, ParseIdError, ParseKeyError,
    RequestPolicyError, SignError, VerifyRequestError,
};

fn library_error<T: std::error::Error + Send + Sync + 'static>() {}

#[test]
fn public_errors_are_send_sync_static() {
    library_error::<CheckClaimError>();
    library_error::<ParseClaimError>();
    library_error::<ParseDidError>();
    library_error::<ParseEventError>();
    library_error::<ParseIdError>();
    library_error::<ParseKeyError>();
    library_error::<RequestPolicyError>();
    library_error::<SignError>();
    library_error::<VerifyRequestError>();
}
