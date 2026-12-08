//! Every public error type is a thread-safe `'static` `std::error::Error`,
//! as the contract's crate rules require of library errors.

use stratum_node_core::{
    CheckAdmissionError, CheckClaimError, MemoryGrantError, MemoryRequestError,
    ParseAdmissionError, ParseClaimError, ParseDidError, ParseEventError, ParseIdError,
    ParseKeyError, ParseMemberStateError, ParsePodPathError, ParseRemovalArchiveError,
    RequestPolicyError, SignError, VerifyRequestError,
};

fn library_error<T: std::error::Error + Send + Sync + 'static>() {}

#[test]
fn public_errors_are_send_sync_static() {
    library_error::<CheckAdmissionError>();
    library_error::<CheckClaimError>();
    library_error::<MemoryGrantError>();
    library_error::<MemoryRequestError>();
    library_error::<ParseAdmissionError>();
    library_error::<ParseMemberStateError>();
    library_error::<ParsePodPathError>();
    library_error::<ParseRemovalArchiveError>();
    library_error::<ParseClaimError>();
    library_error::<ParseDidError>();
    library_error::<ParseEventError>();
    library_error::<ParseIdError>();
    library_error::<ParseKeyError>();
    library_error::<RequestPolicyError>();
    library_error::<SignError>();
    library_error::<VerifyRequestError>();
}
