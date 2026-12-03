//! `stratum setup`: the bootstrap claim flow.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Value as Json};
use stratum_node_core::{ClaimBody, DidNostr, Sha256Digest};

use crate::client::{self, Client};
use crate::error::CliError;
use crate::exit;
use crate::private_file;
use crate::resume::ResumeRecord;
use crate::session::{
    changes_from, claim_json, invalid_preview, readyz, request_preview, to_body, Session,
    SetupOptions, CHALLENGE, CLAIM,
};
use crate::token::BootstrapToken;
use crate::wire::{ChallengeRequest, ChallengeResponse, ClaimResponse};

/// The suffix appended to the key file path for the default resume file.
const RESUME_SUFFIX: &str = ".setup-resume";

impl Session {
    /// `stratum setup --token-file <path> [--set path=value …]`: claims an
    /// unconfigured node for the operator key and commits the initial
    /// configuration.
    ///
    /// The flow:
    ///
    /// 1. Read the bootstrap token and `/readyz`, which must report
    ///    `unconfigured`, and take the node DID from it.
    /// 2. Preview the initial changes and show the diff; stop if the result
    ///    is invalid.
    /// 3. Request a challenge for this key's DID and the same changes.
    /// 4. Check the returned claim body locally: it must name this
    ///    claimant and the node from `/readyz`, must not have expired, must
    ///    answer the challenge ID and base revision, its `config_sha256` must
    ///    be the SHA-256 of the previewed text, and the claim URL must be this
    ///    client's own `/api/v1/bootstrap/claim` URL with method `POST`.
    /// 5. Show the claim fields and ask for confirmation (or `--yes`).
    /// 6. Sign the body verbatim, save the signed request with the token to
    ///    the resume file (`0600`, created exclusively), then send it with
    ///    the token in `Stratum-Bootstrap-Token`.
    /// 7. Check that the response names this administrator and node, print
    ///    the administrator DID, revision and public-config hash, and delete
    ///    the resume file.
    ///
    /// If a resume file exists, steps 1 to 6 are skipped and the saved
    /// request is resent byte for byte, so that a node which committed the
    /// claim but lost the response returns its stored result. The resume
    /// file is kept after a transport failure, a protocol error or a 5xx
    /// response, and deleted after success or any 4xx, which the identical
    /// request can never turn into a success.
    ///
    /// # Errors
    ///
    /// [`CliError::Refused`] for any failed local check,
    /// [`CliError::NotConfirmed`], [`CliError::InvalidPreview`], token, key
    /// and resume-file errors, and transport, protocol and server errors.
    pub fn setup(&self, options: &SetupOptions) -> Result<u8, CliError> {
        let key_path = self.key_path()?;
        let resume_path = options
            .resume_file
            .clone()
            .unwrap_or_else(|| default_resume_path(key_path));
        let client = self.client()?;
        if fs::symlink_metadata(&resume_path).is_ok() {
            return self.resume_setup(&client, &resume_path, options);
        }
        self.fresh_setup(&client, &resume_path, options)
    }

    /// Steps 1 to 7 of [`setup`](Self::setup).
    fn fresh_setup(
        &self,
        client: &Client,
        resume_path: &Path,
        options: &SetupOptions,
    ) -> Result<u8, CliError> {
        let key = self.key()?;
        let claimant = key.public();
        let token = BootstrapToken::read_file(&options.token_file).map_err(|source| {
            CliError::TokenFile {
                path: options.token_file.clone(),
                source,
            }
        })?;
        let changes = changes_from(&options.sets)?;

        let ready = readyz(client)?;
        if ready.status != "unconfigured" {
            return Err(CliError::Refused(format!(
                "the node reports status {:?}, not \"unconfigured\": it has already been set up",
                crate::output::sanitize(&ready.status)
            )));
        }
        let node = ready.node_did;
        let base = ready.head_revision;

        let (preview, preview_raw) = request_preview(client, base, &changes, None)?;
        self.show_preview(&preview)?;
        if !preview.errors.is_empty() {
            self.output()
                .json(&json!({ "preview": preview_raw, "claimed": false }))?;
            return Err(invalid_preview(&preview));
        }

        let request = to_body(&ChallengeRequest {
            did: claimant,
            base_revision: base,
            changes: &changes,
        })?;
        let (challenge, _raw): (ChallengeResponse, Json) =
            client.post(CHALLENGE, &request, None)?.into_json()?;
        let claim_url = client.url(CLAIM);
        let body = check_challenge(&challenge, &claim_url, node, claimant, base, &preview.text)?;
        self.show_claim(&body)?;
        self.output().note(&format!(
            "the claim binds {claimant} as the administrator of {node}"
        ))?;
        let mut report = json!({
            "preview": preview_raw,
            "claim": claim_json(&body),
            "claimed": false,
        });
        if !self.confirmed("claim this node?", options.confirmation)? {
            self.output().json(&report)?;
            return Err(CliError::NotConfirmed);
        }

        let authorization = client::sign(&key, "POST", &claim_url, Some(body.as_bytes()))?;
        let record = ResumeRecord {
            url: claim_url,
            authorization,
            token,
            claim_body: challenge.claim_body,
        };
        record.save(resume_path)?;
        self.output().note(&format!(
            "saved the signed claim to {}; if the response is lost, rerun the same command to resend it",
            resume_path.display()
        ))?;
        let result = self.send_claim(client, &record, resume_path, node, claimant)?;
        report["claimed"] = Json::Bool(true);
        report["result"] = result;
        self.output().json(&report)?;
        Ok(exit::OK)
    }

    /// Resends a saved claim request.
    fn resume_setup(
        &self,
        client: &Client,
        resume_path: &Path,
        options: &SetupOptions,
    ) -> Result<u8, CliError> {
        let key = self.key()?;
        let record = ResumeRecord::load(resume_path)?;
        let claim_url = client.url(CLAIM);
        if record.url != claim_url {
            return Err(CliError::Usage(format!(
                "the saved claim in {} is for {}, not {claim_url}; pass the matching --url",
                resume_path.display(),
                crate::output::sanitize(&record.url)
            )));
        }
        let body = ClaimBody::parse(record.claim_body.as_bytes()).map_err(|err| {
            CliError::FileContents {
                path: resume_path.to_owned(),
                message: format!("the saved claim body is malformed: {err}"),
            }
        })?;
        if body.claimant() != key.public() {
            return Err(CliError::Refused(format!(
                "the saved claim names claimant {}, but this key is {}",
                body.claimant(),
                key.public()
            )));
        }
        if !options.sets.is_empty() {
            self.output().note(
                "note: --set is ignored: resending the saved claim, whose configuration is already fixed",
            )?;
        }
        self.output().note(&format!(
            "resending the saved claim from {}",
            resume_path.display()
        ))?;
        self.show_claim(&body)?;
        let result = self.send_claim(client, &record, resume_path, body.node(), body.claimant())?;
        self.output().json(&json!({
            "claim": claim_json(&body),
            "claimed": true,
            "resumed": true,
            "result": result,
        }))?;
        Ok(exit::OK)
    }

    /// Sends the claim request held in `record` and handles the resume file.
    fn send_claim(
        &self,
        client: &Client,
        record: &ResumeRecord,
        resume_path: &Path,
        node: DidNostr,
        claimant: DidNostr,
    ) -> Result<Json, CliError> {
        let sent = client.post_raw(
            &record.url,
            record.claim_body.as_bytes(),
            Some(&record.authorization),
            Some(record.token.expose()),
        );
        let response = match sent {
            Ok(response) => response,
            Err(err) => {
                self.keep_note(resume_path)?;
                return Err(err);
            }
        };
        if (400..500).contains(&response.status) {
            discard(resume_path)?;
            return Err(response.into_error());
        }
        let parsed = response.into_json::<ClaimResponse>();
        let (claimed, raw) = match parsed {
            Ok(ok) => ok,
            Err(err) => {
                self.keep_note(resume_path)?;
                return Err(err);
            }
        };
        discard(resume_path)?;
        if claimed.administrator != claimant || claimed.node_did != node {
            return Err(CliError::Refused(format!(
                "the node reports administrator {} of {}, not {claimant} of {node}",
                claimed.administrator, claimed.node_did
            )));
        }
        self.output()
            .line(&format!("administrator: {}", claimed.administrator))?;
        self.output().line(&format!("node: {}", claimed.node_did))?;
        self.output()
            .line(&format!("revision: {}", claimed.revision))?;
        self.output().line(&format!(
            "public config hash: {}",
            claimed.public_config_hash
        ))?;
        Ok(raw)
    }

    /// Tells the operator the resume file was kept for a retry.
    fn keep_note(&self, resume_path: &Path) -> Result<(), CliError> {
        self.output().note(&format!(
            "the signed claim is kept in {}; rerun the same command to resend it",
            resume_path.display()
        ))
    }
}

/// Deletes the resume file.
fn discard(resume_path: &Path) -> Result<(), CliError> {
    private_file::remove(resume_path).map_err(|source| CliError::File {
        path: resume_path.to_owned(),
        source,
    })
}

/// Returns `<key file>.setup-resume`.
fn default_resume_path(key_path: &Path) -> PathBuf {
    let mut path = key_path.as_os_str().to_owned();
    path.push(RESUME_SUFFIX);
    PathBuf::from(path)
}

/// Checks a challenge response against what this client asked for and
/// expects, and returns the parsed claim body.
fn check_challenge(
    challenge: &ChallengeResponse,
    claim_url: &str,
    node: DidNostr,
    claimant: DidNostr,
    base_revision: u64,
    previewed_text: &str,
) -> Result<ClaimBody, CliError> {
    if challenge.method != "POST" {
        return Err(CliError::Refused(
            "the challenge names a claim method other than POST".to_owned(),
        ));
    }
    if challenge.url != claim_url {
        return Err(CliError::Refused(format!(
            "the challenge names claim url {}, not {claim_url}",
            crate::output::sanitize(&challenge.url)
        )));
    }
    let body = ClaimBody::parse(challenge.claim_body.as_bytes())
        .map_err(|err| CliError::Refused(format!("the claim body is not acceptable: {err}")))?;
    body.check(client::now()?, &node, &claimant)
        .map_err(|err| CliError::Refused(err.to_string()))?;
    if body.nonce() != challenge.challenge_id {
        return Err(CliError::Refused(
            "the claim body's nonce is not the challenge id".to_owned(),
        ));
    }
    if body.expires_at() != challenge.expires_at {
        return Err(CliError::Refused(
            "the claim body's expiry differs from the challenge's".to_owned(),
        ));
    }
    if body.base_revision().get() != base_revision {
        return Err(CliError::Refused(format!(
            "the claim body is based on revision {}, not {base_revision}",
            body.base_revision()
        )));
    }
    if body.config_sha256() != Sha256Digest::of(previewed_text.as_bytes()) {
        return Err(CliError::Refused(
            "the claim body's config_sha256 is not the hash of the previewed configuration"
                .to_owned(),
        ));
    }
    Ok(body)
}
