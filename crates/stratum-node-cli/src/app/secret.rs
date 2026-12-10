//! `stratum app secret list|set|delete` (Step 4f, slice 2): a member's
//! secrets for one installation.
//!
//! A value never travels in clear and never in an argument. It is read
//! from a file or standard input, encrypted on this machine with `age` to
//! the post-quantum recipient the node's signer states, and sent in an
//! ordinary signed request. Before it is encrypted, the client verifies
//! the node key's signature over that recipient against the node's key
//! from its admission notice, so a gate or a controller that substituted
//! its own recipient is refused here and nothing is sent.

use std::io::{Read as _, Write as _};
use std::path::PathBuf;
use std::str::FromStr as _;

use base64::Engine as _;
use serde_json::{json, Value as Json};
use stratum_node_core::{
    is_valid_secret_name, verify_secret_recipient, DeleteSecretRequest, InstallationId,
    OperationId, SecretResponse, SecretState, SecretsResponse, SetSecretRequest,
    MAX_SECRET_VALUE_BYTES, MIN_SECRET_VALUE_BYTES,
};
use zeroize::Zeroizing;

use super::{Tenant, INSTALLATIONS};
use crate::error::CliError;
use crate::exit;
use crate::origin::GateTarget;
use crate::output::sanitize;
use crate::session::{operation_id, to_body, Confirmation, Session};

/// What `app secret set` prints before it asks: who can read the value.
///
/// # Examples
///
/// ```
/// let statement = stratum_node_cli::SECRET_STATEMENT;
/// assert!(statement.contains("operator can read every secret"));
/// assert!(statement.contains("cannot recall"));
/// ```
pub const SECRET_STATEMENT: &str =
    "The node's operator can read every secret you set: they hold root on the host, the \
     signer's volume and the memory of the job that is given it. The gate, the tunnel that \
     carries your request and the node's controller see only an encrypted value, and the \
     controller cannot plant or swap one. An application that is given a secret can send it \
     anywhere it can reach, and Stratum cannot recall it: rotate the credential at the service \
     it belongs to if you doubt the application.";

/// Where `app secret set` reads the value from.
///
/// # Examples
///
/// ```
/// use stratum_node_cli::SecretSource;
///
/// let from_file = SecretSource::File("token.txt".into());
/// assert!(matches!(from_file, SecretSource::File(_)));
/// assert!(matches!(SecretSource::Stdin, SecretSource::Stdin));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SecretSource {
    /// A file; its bytes are the value, exactly as they are.
    File(PathBuf),
    /// Standard input to its end; its bytes are the value, exactly as they
    /// are (a trailing newline from `echo` is part of the value: use
    /// `printf '%s'`).
    Stdin,
}

/// Options for [`Session::app_secret_set`].
///
/// # Examples
///
/// ```
/// use stratum_node_cli::{Confirmation, SecretSetOptions, SecretSource};
///
/// // `stratum app secret set <installation> api_token --file token.txt --yes`
/// let options = SecretSetOptions {
///     name: "api_token".to_owned(),
///     source: SecretSource::File("token.txt".into()),
///     confirmation: Confirmation::Assumed,
/// };
/// assert_eq!(options.name, "api_token");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretSetOptions {
    /// The secret's name, one the application's manifest declares.
    pub name: String,
    /// Where the value comes from.
    pub source: SecretSource,
    /// Whether to ask first.
    pub confirmation: Confirmation,
}

/// Options for [`Session::app_secret_delete`].
///
/// # Examples
///
/// ```
/// use stratum_node_cli::{Confirmation, SecretDeleteOptions};
///
/// let options = SecretDeleteOptions {
///     name: "api_token".to_owned(),
///     operation_id: None,
///     confirmation: Confirmation::Assumed,
/// };
/// assert_eq!(options.name, "api_token");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretDeleteOptions {
    /// The secret's name.
    pub name: String,
    /// Operation ID to reuse when retrying; random when `None`.
    pub operation_id: Option<String>,
    /// Whether to ask first.
    pub confirmation: Confirmation,
}

/// Reads the value: at most [`MAX_SECRET_VALUE_BYTES`] and at least
/// [`MIN_SECRET_VALUE_BYTES`], into a buffer that is cleared on drop.
fn read_value(source: &SecretSource) -> Result<Zeroizing<Vec<u8>>, CliError> {
    let limit = u64::try_from(MAX_SECRET_VALUE_BYTES).unwrap_or(u64::MAX) + 1;
    let mut value = Zeroizing::new(Vec::with_capacity(MAX_SECRET_VALUE_BYTES + 1));
    match source {
        SecretSource::File(path) => {
            let file = std::fs::File::open(path).map_err(|err| {
                CliError::Usage(format!("cannot read {}: {}", path.display(), err.kind()))
            })?;
            file.take(limit).read_to_end(&mut value)
        }
        SecretSource::Stdin => std::io::stdin().lock().take(limit).read_to_end(&mut value),
    }
    .map_err(|err| CliError::Usage(format!("cannot read the value: {}", err.kind())))?;
    if value.len() < MIN_SECRET_VALUE_BYTES {
        return Err(CliError::Usage("the value is empty".to_owned()));
    }
    if value.len() > MAX_SECRET_VALUE_BYTES {
        return Err(CliError::Usage(format!(
            "the value is longer than {MAX_SECRET_VALUE_BYTES} bytes"
        )));
    }
    Ok(value)
}

/// Encrypts `value` with `age` to `recipient`, a post-quantum recipient,
/// and returns the file in standard base64.
fn encrypt(recipient: &str, value: &[u8]) -> Result<String, CliError> {
    let recipient = age::pq::Recipient::from_str(recipient).map_err(|_| {
        CliError::SecretRefused(
            "the node's secret recipient is not a post-quantum recipient".into(),
        )
    })?;
    let encryptor =
        age::Encryptor::with_recipients(std::iter::once(&recipient as &dyn age::Recipient))
            .map_err(|_| CliError::Local("the value could not be encrypted".to_owned()))?;
    let mut file = Vec::new();
    let mut writer = encryptor
        .wrap_output(&mut file)
        .map_err(|_| CliError::Local("the value could not be encrypted".to_owned()))?;
    writer
        .write_all(value)
        .and_then(|()| writer.finish().map(drop))
        .map_err(|_| CliError::Local("the value could not be encrypted".to_owned()))?;
    Ok(base64::engine::general_purpose::STANDARD.encode(file))
}

impl Tenant<'_> {
    /// `GET …/secrets`, checked: the node's signature over the recipient
    /// verifies against the node's key, and the recipient stated is the
    /// one signed. Returns the answer and the node's key.
    fn secrets(
        &self,
        installation: &InstallationId,
    ) -> Result<(SecretsResponse, stratum_node_core::DidNostr), CliError> {
        let node = self.node()?;
        let (answer, _raw): (SecretsResponse, Json) =
            self.get(&format!("{INSTALLATIONS}/{installation}/secrets"))?;
        let signed = verify_secret_recipient(&answer.recipient_event, &node).map_err(|err| {
            CliError::SecretRefused(format!(
                "the node's signature over its secret recipient does not verify: {err}; \
                 nothing was sent"
            ))
        })?;
        if signed != answer.recipient {
            return Err(CliError::SecretRefused(
                "the recipient the node states is not the one it signed; nothing was sent"
                    .to_owned(),
            ));
        }
        Ok((answer, node))
    }
}

/// One line per declared secret.
fn describe(answer: &SecretsResponse) -> Vec<String> {
    answer
        .secrets
        .iter()
        .map(|secret| {
            let mut line = format!(
                "{}: {}{}",
                sanitize(&secret.name),
                secret.state,
                if secret.required { " (required)" } else { "" }
            );
            if let Some(at) = secret.set_at {
                line.push_str(&format!(
                    " since {}",
                    stratum_node_core::calendar_time_text(at)
                ));
            }
            if let Some(description) = &secret.description {
                line.push_str(&format!(" - {}", sanitize(description)));
            }
            line
        })
        .collect()
}

impl Session {
    /// `stratum app secret list <installation>`: prints the secrets the
    /// application's manifest declares, whether each is required and
    /// whether a value is set, missing (lost since it was set: a restore
    /// carries no secret values) or unset. Never a value. Signed.
    ///
    /// Returns [`exit::SECRET_MISSING`] after printing when a required
    /// secret has no value, so a script can test it.
    ///
    /// # Errors
    ///
    /// [`CliError::SecretRefused`] when the node's signature over its
    /// secret recipient does not verify; and key, transport, protocol and
    /// server errors.
    pub fn app_secret_list(
        &self,
        target: &GateTarget,
        installation: &InstallationId,
    ) -> Result<u8, CliError> {
        self.with_tenant(target, |tenant| {
            let (answer, _node) = tenant.secrets(installation)?;
            let missing = answer
                .secrets
                .iter()
                .any(|secret| secret.required && secret.state != SecretState::Set);
            self.output().json(&json!({
                "installation": installation,
                "secrets": answer.secrets,
                "required_missing": missing,
            }))?;
            self.output()
                .line(&format!("installation: {installation}"))?;
            if answer.secrets.is_empty() {
                self.output().line("the application declares no secrets")?;
            }
            for line in describe(&answer) {
                self.output().line(&line)?;
            }
            Ok(if missing {
                exit::SECRET_MISSING
            } else {
                exit::OK
            })
        })
    }

    /// `stratum app secret set <installation> <name> (--file F | stdin)`:
    /// encrypts a value on this machine to the node's signer and sets it,
    /// or replaces it (effective from the next job; a running job keeps
    /// what it was given). Signed.
    ///
    /// The order: the value is read and its size checked; the node's
    /// signature over its secret recipient is verified against its key
    /// (a failure is exit 65 and nothing is sent); the name is checked
    /// against the declared ones; [`SECRET_STATEMENT`] is printed and the
    /// member asked; then the encrypted value is sent. The value is never
    /// printed, never logged and never an argument, and the buffer that
    /// holds it is cleared when it is dropped.
    ///
    /// # Errors
    ///
    /// [`CliError::Usage`] for a name outside the grammar or a value
    /// outside 1 to 4,096 bytes; [`CliError::SecretRefused`] for a
    /// recipient that does not verify, a name the manifest does not
    /// declare, and the node's refusals (`secret_invalid`,
    /// `secret_undeclared`, `secret_stale`: exit 65);
    /// [`CliError::NotConfirmed`]; and key, transport, protocol and server
    /// errors.
    pub fn app_secret_set(
        &self,
        target: &GateTarget,
        installation: &InstallationId,
        options: &SecretSetOptions,
    ) -> Result<u8, CliError> {
        if !is_valid_secret_name(&options.name) {
            return Err(CliError::Usage(
                "a secret's name is a lower-case letter then up to 31 lower-case letters, \
                 digits or underscores"
                    .to_owned(),
            ));
        }
        let value = read_value(&options.source)?;
        // A retry is a new request with a new operation ID: `age` makes a
        // different file each time, so a request cannot be sent again
        // byte for byte, and the signer keeps the one signed last.
        let operation = operation_id(None)?;
        self.with_tenant(target, |tenant| {
            let (listed, node) = tenant.secrets(installation)?;
            if !listed.secrets.iter().any(|s| s.name == options.name) {
                return Err(CliError::SecretRefused(format!(
                    "the application does not declare a secret named {}; nothing was sent",
                    sanitize(&options.name)
                )));
            }
            let output = self.output();
            output.line(&format!("installation: {installation}"))?;
            output.line(&format!(
                "secret: {} ({} bytes, encrypted here to the node's signer)",
                options.name,
                value.len()
            ))?;
            output.line(SECRET_STATEMENT)?;
            if !self.confirmed(
                &format!(
                    "set secret {} of installation {installation}?",
                    options.name
                ),
                options.confirmation,
            )? {
                return Err(CliError::NotConfirmed);
            }
            let value_age = encrypt(&listed.recipient, &value)?;
            drop(value);
            tenant.note_operation(
                &operation,
                &format!(" --file/stdin (same value) {}", options.name),
            )?;
            let body = to_body(&SetSecretRequest {
                node,
                name: options.name.clone(),
                value_age,
                operation_id: operation.clone(),
            })?;
            let (answer, _raw): (SecretResponse, Json) =
                tenant.post(&format!("{INSTALLATIONS}/{installation}/secret"), &body)?;
            check_answer(&answer, &options.name, SecretState::Set)?;
            self.output().json(&json!({
                "operation_id": operation.as_str(),
                "installation": installation,
                "secret": answer.secret,
            }))?;
            self.output().line(&format!(
                "secret {} is set; the next job of this installation is given it",
                options.name
            ))?;
            Ok(exit::OK)
        })
    }

    /// `stratum app secret delete <installation> <name>`: removes a secret
    /// at the node's signer. A job that requires it then fails with the
    /// outcome `secret_missing`. Asks first. Signed.
    ///
    /// # Errors
    ///
    /// [`CliError::Usage`] for a name outside the grammar;
    /// [`CliError::NotConfirmed`]; [`CliError::SecretRefused`] for a name
    /// the manifest does not declare; and key, transport, protocol and
    /// server errors.
    pub fn app_secret_delete(
        &self,
        target: &GateTarget,
        installation: &InstallationId,
        options: &SecretDeleteOptions,
    ) -> Result<u8, CliError> {
        if !is_valid_secret_name(&options.name) {
            return Err(CliError::Usage(
                "a secret's name is a lower-case letter then up to 31 lower-case letters, \
                 digits or underscores"
                    .to_owned(),
            ));
        }
        let operation: OperationId = operation_id(options.operation_id.as_deref())?;
        self.with_tenant(target, |tenant| {
            let node = tenant.node()?;
            if !self.confirmed(
                &format!(
                    "delete secret {} of installation {installation}? A job that requires it \
                     will fail until it is set again",
                    options.name
                ),
                options.confirmation,
            )? {
                return Err(CliError::NotConfirmed);
            }
            tenant.note_operation(&operation, &format!(" {}", options.name))?;
            let body = to_body(&DeleteSecretRequest {
                node,
                name: options.name.clone(),
                operation_id: operation.clone(),
            })?;
            let (answer, _raw): (SecretResponse, Json) = tenant.post(
                &format!("{INSTALLATIONS}/{installation}/secret-delete"),
                &body,
            )?;
            check_answer(&answer, &options.name, SecretState::Unset)?;
            self.output().json(&json!({
                "operation_id": operation.as_str(),
                "installation": installation,
                "secret": answer.secret,
            }))?;
            self.output()
                .line(&format!("secret {} is deleted", options.name))?;
            Ok(exit::OK)
        })
    }
}

/// The node's answer must name the secret acted on, in the state asked for.
fn check_answer(answer: &SecretResponse, name: &str, state: SecretState) -> Result<(), CliError> {
    if answer.secret.name == name && answer.secret.state == state {
        Ok(())
    } else {
        Err(CliError::Refused(format!(
            "asked for secret {} to be {state}, the node answered with {} as {}",
            sanitize(name),
            sanitize(&answer.secret.name),
            answer.secret.state
        )))
    }
}
