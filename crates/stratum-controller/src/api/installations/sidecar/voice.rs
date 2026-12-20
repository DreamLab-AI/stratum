//! A narrow adapter for the existing signed, metered sidecar dispatch.
//! No worker, application, endpoint, policy class or revision comes from the browser.
use super::super::{parse_body, require_active_member, Mutating};
use super::{ApiError, App, Call, Posted, Refusal, RequestCtx, Store, UnixTime};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde::Deserialize;
use serde_json::{json, Value};
use stratum_node_core::{DidNostr, MemberState, OperationId};
use stratum_store::{InstallationState, Mutation, SlotState};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Speak { voice: String, text: String },
    Transcribe { data: String },
}

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Speech,
    Transcript,
}

pub(super) fn unavailable() -> ApiError {
    ApiError::conflict("session voice unavailable")
}

pub(super) fn eligible(store: &Store, owner: DidNostr, generation: u64) -> Result<bool, Refusal> {
    Ok(store
        .member(owner)?
        .is_some_and(|m| m.state() == MemberState::Active && m.generation() == generation)
        && store
            .workspace_slot_of(owner, generation)?
            .is_some_and(|slot| slot.state() == SlotState::Assigned && slot.quarantine().is_none()))
}

impl Request {
    fn arguments(self, revision: u64) -> Result<(Kind, Value), ApiError> {
        match self {
            Self::Speak { voice, text }
                if voice == "jarvis"
                    && !text.trim().is_empty()
                    && text.len() <= 160
                    && !text.chars().any(char::is_control) =>
            {
                Ok((
                    Kind::Speech,
                    json!({"revision":revision,"data_class":"private","voice":"jarvis","response_type":"audio/wav","input":text}),
                ))
            }
            // The broker validates Ogg pages, Opus channels, duration and decoding.
            Self::Transcribe { data }
                if data.len() <= 16_000
                    && STANDARD.decode(&data).is_ok_and(|bytes| {
                        bytes.starts_with(b"OggS") && bytes.get(28..38) == Some(b"OpusHead\x01\x01")
                    }) =>
            {
                Ok((
                    Kind::Transcript,
                    json!({"revision":revision,"data_class":"private","input_type":"audio/ogg","input":data}),
                ))
            }
            _ => Err(ApiError::bad_request("invalid session voice input")),
        }
    }
}

fn installation(
    store: &Store,
    owner: DidNostr,
    generation: u64,
    application: &str,
) -> Result<String, Refusal> {
    let mut candidates = store
        .installations_of(owner, generation)?
        .into_iter()
        .filter(|row| {
            row.application_id() == application && row.state() == InstallationState::Active
        });
    let row = candidates.next().ok_or_else(unavailable)?;
    if candidates.next().is_some() {
        return Err(unavailable().into());
    }
    if row.schedule_paused() {
        return Err(unavailable().into());
    }
    Ok(row.id().to_owned())
}

/// A readiness hint only. Neither probe the broker nor spend a grant on attach.
pub(in crate::api) fn available(
    app: &App,
    owner: DidNostr,
    generation: u64,
    now: UnixTime,
) -> Result<bool, Refusal> {
    use std::os::unix::fs::FileTypeExt;
    let Some(pin) = &app.session_voice else {
        return Ok(false);
    };
    let Some(path) = &app.provider_socket else {
        return Ok(false);
    };
    if !std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_socket()) {
        return Ok(false);
    }
    let core = app.core();
    let store = &core.store;
    if !eligible(store, owner, generation)? {
        return Ok(false);
    }
    let leases = store.current_leases_of(owner)?;
    for (id, tool) in [
        (pin.speech.to_hex(), "shared_speech"),
        (pin.transcription.to_hex(), "shared_transcribe"),
    ] {
        let target = installation(store, owner, generation, &id)?;
        let manifest = super::manifest_of(store, &id)?.ok_or_else(unavailable)?;
        if manifest.profile != super::ManifestProfile::Sidecar
            || !manifest.tools.iter().any(|t| t == tool)
        {
            return Ok(false);
        }
        let lease = leases
            .iter()
            .find(|l| l.installation_id() == target)
            .ok_or_else(unavailable)?;
        if !super::live(store, app, lease, now)? {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) fn prepare(
    app: &App,
    store: &Store,
    ctx: &RequestCtx,
    now: UnixTime,
) -> Result<(String, Posted<Call>, Kind), Refusal> {
    let Mutating::Fresh(verified) = ctx.authenticate_mutation(store, now, require_active_member)?
    else {
        return Err(ApiError::conflict("operation already submitted").into());
    };
    let pin = app
        .session_voice
        .as_ref()
        .filter(|_| app.provider_socket.is_some())
        .ok_or_else(unavailable)?;
    let owner = verified.signer();
    let generation = store.member(owner)?.ok_or_else(unavailable)?.generation();
    if !eligible(store, owner, generation)? {
        return Err(ApiError::forbidden("assigned workspace required").into());
    }
    let (kind, query) = parse_body::<Request>(ctx)?.arguments(pin.revision.get())?;
    let (application, tool) = match kind {
        Kind::Speech => (pin.speech.to_hex(), "shared_speech"),
        Kind::Transcript => (pin.transcription.to_hex(), "shared_transcribe"),
    };
    let id = installation(store, owner, generation, &application)?;
    let operation_id =
        OperationId::try_from(verified.event_id().to_hex()).map_err(|_| unavailable())?;
    let mutation = Mutation::from_verified(&verified, now).with_operation_id(operation_id.clone());
    let request = Call {
        operation_id,
        tool: tool.into(),
        arguments: json!({"stratum_provider":query}),
    };
    Ok((id, Posted { mutation, request }, kind))
}

impl Kind {
    pub(super) fn valid(self, output: &Value) -> bool {
        match self {
            Self::Transcript => {
                output.as_object().is_some_and(|o| o.len() == 1)
                    && output["text"].as_str().is_some_and(|s| {
                        !s.trim().is_empty() && s.len() <= 4096 && !s.chars().any(char::is_control)
                    })
            }
            Self::Speech => {
                output.as_object().is_some_and(|o| o.len() == 2)
                    && output["mimeType"] == "audio/wav"
                    && output["data"]
                        .as_str()
                        .and_then(|s| STANDARD.decode(s).ok())
                        .is_some_and(|b| canonical_wav(&b))
            }
        }
    }
}

fn canonical_wav(b: &[u8]) -> bool {
    (46..=384_044).contains(&b.len())
        && b.len().is_multiple_of(2)
        && &b[..4] == b"RIFF"
        && u32::try_from(b.len() - 8).is_ok_and(|n| b[4..8] == n.to_le_bytes())
        && &b[8..24] == b"WAVEfmt \x10\0\0\0\x01\0\x01\0"
        && b[24..28] == 24_000_u32.to_le_bytes()
        && b[28..32] == 48_000_u32.to_le_bytes()
        && &b[32..40] == b"\x02\0\x10\0data"
        && u32::try_from(b.len() - 44).is_ok_and(|n| b[40..44] == n.to_le_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SessionVoice;

    #[test]
    fn pins_are_explicit_and_distinct() {
        let id = "b".repeat(32);
        assert!(format!("1:{id}:{}", "c".repeat(32))
            .parse::<SessionVoice>()
            .is_ok());
        for bad in [
            String::new(),
            format!("1:{id}:{id}"),
            format!("0:{id}:{}", "c".repeat(32)),
            format!("1:{id}:x"),
            format!("1:{id}:{}:extra", "c".repeat(32)),
        ] {
            assert!(bad.parse::<SessionVoice>().is_err());
        }
    }

    #[test]
    fn only_explicit_bounded_speech_can_select_jarvis() {
        let body = |s: &str| {
            Request::Speak {
                voice: "jarvis".into(),
                text: s.into(),
            }
            .arguments(7)
        };
        let (_, q) = body(&"é".repeat(80)).expect("valid input");
        assert_eq!(q["voice"], "jarvis");
        assert_eq!(q["revision"], 7);
        assert_eq!(q["data_class"], "private");
        assert_eq!(q["response_type"], "audio/wav");
        for s in [" ", "a\nb", &"é".repeat(81)] {
            assert!(body(s).is_err());
        }
        for bad in [
            r#"{"op":"speak","text":"a"}"#,
            r#"{"op":"speak","text":"a","voice":"jarvis","url":"x"}"#,
            r#"{"op":"transcribe","data":"a","voice":"jarvis"}"#,
            r#"{"op":"speak","voice":"jarvis","voice":"other","text":"a"}"#,
        ] {
            assert!(serde_json::from_str::<Request>(bad).is_err());
        }
        assert!(Request::Speak {
            voice: "alba".into(),
            text: "test".into()
        }
        .arguments(1)
        .is_err());
    }

    #[test]
    fn bounded_transcription_has_no_voice_or_endpoint() {
        let mut clip = vec![0; 12000];
        clip[..4].copy_from_slice(b"OggS");
        clip[28..38].copy_from_slice(b"OpusHead\x01\x01");
        let request = |data| Request::Transcribe { data }.arguments(1);
        let (_, q) = request(STANDARD.encode(&clip)).expect("valid input");
        assert_eq!(
            q,
            json!({"input":STANDARD.encode(&clip),"revision":1,"input_type":"audio/ogg","data_class":"private"})
        );
        clip.push(0);
        assert!(request(STANDARD.encode(&clip)).is_err());
        assert!(request("!".into()).is_err());
        assert!(Kind::Transcript.valid(&json!({"text":"ok"})));
        for invalid in [
            json!({"text":"ok\n"}),
            json!({"text":"","extra":true}),
            json!({"text":"ok","extra":1}),
        ] {
            assert!(!Kind::Transcript.valid(&invalid));
        }
    }

    #[test]
    fn audio_must_be_a_complete_bounded_canonical_wave() {
        let mut wav=b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\xc0\x5d\0\0\x80\xbb\0\0\x02\0\x10\0data\x02\0\0\0\0\0".to_vec();
        assert!(canonical_wav(&wav));
        for index in [0, 4, 8, 12, 16, 20, 22, 24, 28, 32, 34, 36, 40] {
            wav[index] ^= 1;
            assert!(!canonical_wav(&wav));
            wav[index] ^= 1;
        }
        wav.resize(384_046, 0);
        assert!(!canonical_wav(&wav));
    }
}
