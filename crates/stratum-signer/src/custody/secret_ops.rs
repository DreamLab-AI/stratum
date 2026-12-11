//! The signer's operations on secret values (Step 4f, slice 2): set,
//! delete, list and release. See [`crate::secrets`] for what is stored.

use std::path::Path;
use std::sync::Arc;

use stratum_node_core::{
    is_valid_secret_name, verify_request, DidNostr, ExpectedRequest, RequestPolicy,
    SetSecretRequest, MAX_SECRET_VALUE_BYTES, MIN_SECRET_VALUE_BYTES,
};
use zeroize::Zeroizing;

use super::{AppKey, Custody, Refusal};
use crate::keylock::KeyLock;
use crate::keys::KeysError;
use crate::keystore::KeystoreError;
use crate::secrets::{Secrets, SecretsError, Stamp};
use crate::wire::{
    codes, DeleteSecretAnswer, KeyState, ReleaseSecretRequest, SecretListEntry, SecretListResponse,
    SetSecretAnswer, SetSecretWire,
};

/// The largest request body the signer accepts for a secret, a little
/// under the signer's 16 KiB request bound so the head still fits.
const MAX_BODY_LEN: usize = 15 * 1024;

impl Custody {
    /// Gives the signer its secrets volume at `root`: reads or makes the
    /// signer's post-quantum identity there, and removes the records of
    /// keys the signer does not hold.
    ///
    /// # Errors
    ///
    /// [`KeysError::Directory`] when the directory or its identity cannot
    /// be used. An identity that cannot be read is never replaced.
    ///
    /// # Panics
    ///
    /// Panics if the key table's lock is poisoned.
    pub fn with_secrets(mut self, root: &Path) -> Result<Self, KeysError> {
        let secrets = Secrets::open(root).map_err(|err| {
            tracing::error!(error = %err, "the secrets directory cannot be used");
            KeysError::Directory(KeystoreError::Format(
                crate::keystore::KeystoreFormatError::Malformed,
            ))
        })?;
        let known: Vec<DidNostr> = self
            .apps
            .read()
            .expect("key table lock poisoned")
            .keys()
            .copied()
            .collect();
        let damaged = self
            .damaged
            .lock()
            .expect("damaged list lock poisoned")
            .clone();
        let swept = secrets.sweep_orphans(&known, &damaged);
        if swept > 0 {
            tracing::warn!(
                keys = swept,
                "removed the secrets of keys this signer does not hold"
            );
        }
        self.secrets = Some(secrets);
        Ok(self)
    }

    /// The secrets volume, or 503 `secrets_unavailable`.
    pub(super) fn secrets_volume(&self) -> Result<&Secrets, Refusal> {
        self.secrets.as_ref().ok_or_else(|| {
            Refusal::new(
                503,
                codes::SECRETS_UNAVAILABLE,
                "the signer was started without a secrets directory",
            )
        })
    }

    /// Removes every record of `pk`; nothing to do without a volume.
    pub(super) fn remove_secrets(&self, pk: &DidNostr) -> Result<(), Refusal> {
        match &self.secrets {
            Some(secrets) => secrets.remove_key(pk).map_err(|err| {
                tracing::error!(error = %err, "a key's secrets could not be removed");
                Refusal::internal()
            }),
            None => Ok(()),
        }
    }

    fn app_by_installation(&self, installation: &str) -> Option<Arc<KeyLock<AppKey>>> {
        let entries: Vec<Arc<KeyLock<AppKey>>> = self
            .apps
            .read()
            .expect("key table lock poisoned")
            .values()
            .map(Arc::clone)
            .collect();
        entries.into_iter().find(|entry| {
            let key = entry.lock();
            !key.destroyed && key.record.meta.installation == installation
        })
    }

    /// `POST /v1/secrets`: verifies the member's request and stores it.
    ///
    /// The signer checks, itself and in this order: the sizes and that
    /// neither text holds a line break; the installation has a key it
    /// holds; the `Authorization` verifies for `POST` on the key record's
    /// origin followed by `/api/v1/installations/<installation>/secret`,
    /// over the body's exact bytes, within 60 s of the signer's clock, and
    /// its signer is the key record's owner; the body is a
    /// [`SetSecretRequest`] naming this node and a name in the grammar; the
    /// value is an `age` file for the signer's recipient, with one
    /// recipient stanza, that decrypts to 1 to 4,096 bytes. Then the
    /// request is stored as received unless a request signed later is.
    ///
    /// # Errors
    ///
    /// A [`Refusal`]: 404 `unknown_key`, 400 `secret_invalid` (every check
    /// above that is not the next), 409 `secret_stale`, 503
    /// `secrets_unavailable`, 500 `internal`.
    ///
    /// # Panics
    ///
    /// Panics if a key lock is poisoned.
    pub fn set_secret(&self, request: &SetSecretWire) -> Result<SetSecretAnswer, Refusal> {
        let secrets = self.secrets_volume()?;
        let invalid = |why: &str| {
            tracing::info!(reason = why, "a secret request is refused");
            Refusal::new(
                400,
                codes::SECRET_INVALID,
                "the secret request is not acceptable",
            )
        };
        if request.body.len() > MAX_BODY_LEN
            || request.authorization.len() > MAX_BODY_LEN
            || request.body.contains(['\n', '\r'])
            || request.authorization.contains(['\n', '\r'])
        {
            return Err(invalid("size or line break"));
        }
        let entry = self
            .app_by_installation(&request.installation)
            .ok_or_else(Refusal::unknown_key)?;
        let key = entry.lock();
        if key.destroyed {
            return Err(Refusal::unknown_key());
        }
        let meta = &key.record.meta;
        let url = format!(
            "{}/api/v1/installations/{}/secret",
            meta.origin, meta.installation
        );
        let expected = ExpectedRequest::new("POST", &url, Some(request.body.as_bytes()));
        let verified = verify_request(
            &request.authorization,
            &expected,
            self.clock.now(),
            &RequestPolicy::new(),
        )
        .map_err(|err| {
            invalid(match err {
                stratum_node_core::VerifyRequestError::CreatedTooLongAgo { .. }
                | stratum_node_core::VerifyRequestError::CreatedTooFarInFuture { .. } => "clock",
                stratum_node_core::VerifyRequestError::PayloadMismatch => "payload",
                _ => "signature or url",
            })
        })?;
        if verified.signer() != meta.owner {
            return Err(invalid("not the owner"));
        }
        let parsed: SetSecretRequest =
            serde_json::from_str(&request.body).map_err(|_| invalid("shape"))?;
        if parsed.node != self.node.did() {
            return Err(invalid("another node"));
        }
        if !is_valid_secret_name(&parsed.name) {
            return Err(invalid("name"));
        }
        let length = secrets
            .check_value(&parsed.value_age)
            .map_err(|_| invalid("value"))?;
        debug_assert!(
            (MIN_SECRET_VALUE_BYTES..=MAX_SECRET_VALUE_BYTES).contains(&length),
            "check_value bounds the length"
        );
        let stamp = Stamp {
            event_id: verified.event_id().to_hex(),
            created_at: verified.created_at().as_secs(),
        };
        let pk = key.record.material.did();
        let written = secrets
            .store(
                &pk,
                &parsed.name,
                &request.authorization,
                &request.body,
                &stamp,
            )
            .map_err(|err| match err {
                SecretsError::Stale => Refusal::new(
                    409,
                    codes::SECRET_STALE,
                    "a request signed later is stored for this name",
                ),
                SecretsError::BadName | SecretsError::Invalid => invalid("record"),
                other => {
                    tracing::error!(error = %other, "a secret could not be stored");
                    Refusal::internal()
                }
            })?;
        drop(key);
        tracing::info!(pk = %pk.to_hex(), name = %parsed.name, written, "secret set");
        Ok(SetSecretAnswer {
            pk,
            name: parsed.name,
            event_id: stamp.event_id,
            created_at: stamp.created_at,
            written,
        })
    }

    /// `DELETE /v1/secrets/{pk}/{name}`: removes one record. Idempotent.
    ///
    /// # Errors
    ///
    /// A [`Refusal`]: 400 `secret_invalid` for a name outside the grammar,
    /// 503 `secrets_unavailable`, 500 `internal`.
    ///
    /// # Panics
    ///
    /// Panics if a key lock is poisoned.
    pub fn delete_secret(&self, pk: &DidNostr, name: &str) -> Result<DeleteSecretAnswer, Refusal> {
        let secrets = self.secrets_volume()?;
        if !is_valid_secret_name(name) {
            return Err(Refusal::new(
                400,
                codes::SECRET_INVALID,
                "the secret request is not acceptable",
            ));
        }
        let Some(entry) = self.app(pk) else {
            return Ok(DeleteSecretAnswer { deleted: false });
        };
        let key = entry.lock();
        if key.destroyed {
            return Ok(DeleteSecretAnswer { deleted: false });
        }
        let deleted = secrets.delete(pk, name).map_err(|err| {
            tracing::error!(error = %err, "a secret could not be removed");
            Refusal::internal()
        })?;
        drop(key);
        tracing::info!(pk = %pk.to_hex(), name, deleted, "secret deleted");
        Ok(DeleteSecretAnswer { deleted })
    }

    /// `GET /v1/secrets`: every record, as names and the stored request's
    /// identity. Never a value and never a ciphertext.
    ///
    /// # Errors
    ///
    /// A [`Refusal`]: 503 `secrets_unavailable`, 500 `internal`.
    pub fn list_secrets(&self) -> Result<SecretListResponse, Refusal> {
        let secrets = self.secrets_volume()?;
        let listed = secrets.list().map_err(|err| {
            tracing::error!(error = %err, "the secrets could not be listed");
            Refusal::internal()
        })?;
        Ok(SecretListResponse {
            secrets: listed
                .into_iter()
                .map(|entry| SecretListEntry {
                    pk: entry.pk,
                    name: entry.name,
                    event_id: entry.stamp.event_id,
                    created_at: entry.stamp.created_at,
                })
                .collect(),
        })
    }

    /// `POST /v1/secret`: gives the decrypted value of one secret to one
    /// lease, once.
    ///
    /// Checks, in order: the name is in the grammar; the key is an
    /// application key this signer holds; under the key's lock the key is
    /// enabled and a window for this lease is open by the signer's clock
    /// (the test a signature makes); this lease has not been given this
    /// name; a record exists. The value is marked released before it is
    /// returned, so a lost answer costs that lease the value.
    ///
    /// # Errors
    ///
    /// A [`Refusal`]: 400 `secret_invalid`, 403 `key_disabled`, 403
    /// `no_window`, 409 `secret_released`, 404 `no_secret`, 503
    /// `secrets_unavailable`, 500 `internal`.
    ///
    /// # Panics
    ///
    /// Panics if a key lock is poisoned.
    pub fn release_secret(
        &self,
        request: &ReleaseSecretRequest,
    ) -> Result<Zeroizing<Vec<u8>>, Refusal> {
        let secrets = self.secrets_volume()?;
        if !is_valid_secret_name(&request.name) {
            return Err(Refusal::new(
                400,
                codes::SECRET_INVALID,
                "the secret request is not acceptable",
            ));
        }
        if request.pk == self.node.did() {
            return Err(Refusal::key_disabled());
        }
        let entry = self.app(&request.pk).ok_or_else(Refusal::key_disabled)?;
        let mut key = entry.lock_to_sign();
        if key.destroyed || key.record.state != KeyState::Enabled || key.halted {
            return Err(Refusal::key_disabled());
        }
        let now = self.now();
        key.open_windows(now);
        if !key.windows.contains_key(&request.lease) {
            return Err(Refusal::new(
                403,
                codes::NO_WINDOW,
                "no window is open for this key and lease",
            ));
        }
        let marker = (request.lease, request.name.clone());
        if key.released.contains(&marker) {
            return Err(Refusal::new(
                409,
                codes::SECRET_RELEASED,
                "this lease has been given this secret",
            ));
        }
        let value = secrets
            .value(&request.pk, &request.name)
            .map_err(|err| {
                tracing::error!(error = %err, "a secret could not be read");
                Refusal::internal()
            })?
            .ok_or_else(|| Refusal::new(404, codes::NO_SECRET, "no secret of this name is held"))?;
        key.released.insert(marker);
        Ok(value)
    }
}
