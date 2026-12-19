//! Interactive workspace session attach types and RFC 6455 WebSocket framing
//! (Step 4b).
//!
//! A member attaches to their workspace worker in two steps through the gate:
//!
//! 1. `POST /api/v1/sessions/attach` (NIP-98 signed) with [`AttachRequest`].
//!    The controller checks active membership, ensures the member has an
//!    assigned workspace slot and running workspace worker, and returns a
//!    single-use [`AttachTicketResponse`].
//! 2. `GET /api/v1/sessions/stream` (NIP-98 signed, WebSocket upgrade) carrying
//!    the ticket in [`ATTACH_TICKET_HEADER`]. The controller verifies the
//!    caller matches the ticket's owner, consumes the ticket once, and bridges
//!    WebSocket binary frames (raw PTY bytes) and text frames
//!    ([`AttachControl`]) to the runner's `docker exec` PTY into the member's
//!    private tmux server.

use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};

use crate::UnixTime;

/// HTTP header carrying the single-use attach ticket on
/// `GET /api/v1/sessions/stream`.
pub const ATTACH_TICKET_HEADER: &str = "x-stratum-attach-ticket";

/// WebSocket subprotocol negotiated for browser-origin interactive workspace
/// attaches (`Sec-WebSocket-Protocol`), paired with
/// `stratum.ticket.<64 lower-case hex>`.
pub const ATTACH_WS_SUBPROTOCOL: &str = "stratum.attach.v1";

/// Prefix of the second `Sec-WebSocket-Protocol` token carrying the single-use
/// attach ticket for browser WebSocket upgrades.
pub const ATTACH_WS_TICKET_PREFIX: &str = "stratum.ticket.";

/// Internal header written by `stratum-gate` on `tenant.sock` carrying the
/// verified browser `Origin` of a session attach or browser WebSocket upgrade.
/// Never accepted from an external caller; the gate builds upstream headers
/// from an explicit allowlist.
pub const BROWSER_SESSION_ORIGIN_HEADER: &str = "x-stratum-browser-session-origin";

/// Returns `true` when `ticket` is exactly 64 lower-case hexadecimal digits.
#[must_use]
pub fn is_valid_attach_ticket(ticket: &str) -> bool {
    ticket.len() == 64
        && ticket
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Formats the `Sec-WebSocket-Protocol` protocol list for a browser attach
/// upgrade, returning `None` if `ticket` is not 64 lower-case hex digits.
#[must_use]
pub fn format_browser_ws_protocols(ticket: &str) -> Option<[String; 2]> {
    if !is_valid_attach_ticket(ticket) {
        return None;
    }
    Some([
        ATTACH_WS_SUBPROTOCOL.to_owned(),
        format!("{ATTACH_WS_TICKET_PREFIX}{ticket}"),
    ])
}

/// Parses a `Sec-WebSocket-Protocol` header from a browser attach upgrade and
/// returns the 64-char lower-case hex attach ticket.
///
/// Requires [`ATTACH_WS_SUBPROTOCOL`] and one valid `stratum.ticket.<64-hex>`
/// token in any order, with no duplicate or unexpected tokens.
#[must_use]
pub fn parse_browser_ws_ticket(header: &str) -> Option<&str> {
    let mut saw_proto = false;
    let mut ticket: Option<&str> = None;
    for raw in header.split(',') {
        let token = raw.trim();
        if token.is_empty() {
            return None;
        }
        if token == ATTACH_WS_SUBPROTOCOL {
            if saw_proto {
                return None;
            }
            saw_proto = true;
        } else {
            let candidate = token.strip_prefix(ATTACH_WS_TICKET_PREFIX)?;
            if ticket.is_some() || !is_valid_attach_ticket(candidate) {
                return None;
            }
            ticket = Some(candidate);
        }
    }
    if saw_proto {
        ticket
    } else {
        None
    }
}

/// Default interactive tmux session name when the caller omits `session`.
pub const DEFAULT_SESSION_NAME: &str = "main";

/// Default terminal width in columns.
pub const DEFAULT_TERM_COLS: u16 = 80;

/// Default terminal height in rows.
pub const DEFAULT_TERM_ROWS: u16 = 24;

/// Maximum terminal dimension (columns or rows) accepted on attach or resize.
pub const MAX_TERM_DIM: u16 = 1000;

/// Maximum length of a session name in bytes.
pub const MAX_SESSION_NAME_LEN: usize = 32;

/// Maximum WebSocket payload size accepted on the session stream: 64 KiB.
pub const MAX_WS_PAYLOAD_BYTES: usize = 64 * 1024;

/// Returns `true` when `name` is a valid interactive session name: 1 to 32
/// ASCII characters starting with a lower-case letter or digit, followed by
/// lower-case letters, digits, `-` or `_`.
pub fn is_valid_session_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_SESSION_NAME_LEN {
        return false;
    }
    let first = bytes[0];
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_')
}

/// Clamps terminal dimensions into `1..=MAX_TERM_DIM`, substituting defaults
/// when zero.
pub fn clamp_term_size(cols: u16, rows: u16) -> (u16, u16) {
    let cols = if cols == 0 {
        DEFAULT_TERM_COLS
    } else {
        cols.min(MAX_TERM_DIM)
    };
    let rows = if rows == 0 {
        DEFAULT_TERM_ROWS
    } else {
        rows.min(MAX_TERM_DIM)
    };
    (cols, rows)
}

fn default_cols() -> u16 {
    DEFAULT_TERM_COLS
}

fn default_rows() -> u16 {
    DEFAULT_TERM_ROWS
}

fn default_session() -> String {
    DEFAULT_SESSION_NAME.to_owned()
}

/// Request body of `POST /api/v1/sessions/attach`.
///
/// # Example
///
/// ```
/// use stratum_node_core::AttachRequest;
///
/// let req: AttachRequest = serde_json::from_str(r#"{"cols":120,"rows":40,"session":"work"}"#).unwrap();
/// assert_eq!(req.cols, 120);
/// assert_eq!(req.rows, 40);
/// assert_eq!(req.session, "work");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttachRequest {
    /// Initial terminal width in columns (`1..=1000`).
    #[serde(default = "default_cols")]
    pub cols: u16,
    /// Initial terminal height in rows (`1..=1000`).
    #[serde(default = "default_rows")]
    pub rows: u16,
    /// Private tmux session name inside the member's workspace worker.
    #[serde(default = "default_session")]
    pub session: String,
}

impl Default for AttachRequest {
    fn default() -> Self {
        Self {
            cols: DEFAULT_TERM_COLS,
            rows: DEFAULT_TERM_ROWS,
            session: DEFAULT_SESSION_NAME.to_owned(),
        }
    }
}

/// Response body of `POST /api/v1/sessions/attach`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachTicketResponse {
    /// Single-use 64-character lower-case hex ticket for
    /// `GET /api/v1/sessions/stream`.
    pub ticket: String,
    /// Unix time after which the ticket is refused.
    pub expires_at: UnixTime,
    /// Workspace slot mounted at `/workspace` in the worker.
    pub slot: String,
    /// Private tmux session name that the stream attaches to.
    pub session: String,
    /// Whether this attach found the member's workspace worker already
    /// running and kept it (`Some(true)`), or started or replaced it
    /// (`Some(false)`: a replaced worker ends the member's `tmux` sessions).
    ///
    /// `None` means the node did not say: an alpha.23 or earlier node leaves
    /// the key out, and a client must read that as unknown, never as
    /// `false`. A node from alpha.24 always says. The key is left out of the
    /// JSON when `None`, so an older client sees the answer it always saw.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reused: Option<bool>,
}

/// JSON control messages sent as WebSocket text frames on
/// `GET /api/v1/sessions/stream`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum AttachControl {
    /// Resize the remote PTY to `cols` × `rows`.
    Resize {
        /// New terminal width in columns.
        cols: u16,
        /// New terminal height in rows.
        rows: u16,
    },
}

/// Minimal, zero-I/O RFC 6455 WebSocket handshake and frame codec.
pub mod ws {
    use base64::Engine as _;
    use sha1::{Digest as _, Sha1};

    use super::{MAX_WS_PAYLOAD_BYTES, STANDARD};

    /// RFC 6455 §1.3 globally unique identifier concatenated to
    /// `Sec-WebSocket-Key`.
    const WS_GUID: &[u8] = b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

    /// WebSocket frame opcodes handled on the session stream.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[non_exhaustive]
    pub enum Opcode {
        /// UTF-8 text frame (`0x1`, JSON [`super::AttachControl`]).
        Text,
        /// Binary frame (`0x2`, raw PTY bytes).
        Binary,
        /// Connection close (`0x8`).
        Close,
        /// Ping (`0x9`).
        Ping,
        /// Pong (`0xA`).
        Pong,
    }

    impl Opcode {
        const fn byte(self) -> u8 {
            match self {
                Self::Text => 0x1,
                Self::Binary => 0x2,
                Self::Close => 0x8,
                Self::Ping => 0x9,
                Self::Pong => 0xA,
            }
        }

        const fn from_byte(raw: u8) -> Option<Self> {
            match raw {
                0x1 => Some(Self::Text),
                0x2 => Some(Self::Binary),
                0x8 => Some(Self::Close),
                0x9 => Some(Self::Ping),
                0xA => Some(Self::Pong),
                _ => None,
            }
        }
    }

    /// A decoded, unfragmented WebSocket frame.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Frame {
        /// Frame opcode.
        pub opcode: Opcode,
        /// Unmasked payload bytes.
        pub payload: Vec<u8>,
    }

    /// Errors returned when decoding a WebSocket frame.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
    #[non_exhaustive]
    pub enum FrameError {
        /// A reserved bit, fragmented frame or unsupported opcode was seen.
        #[error("unsupported WebSocket frame")]
        Unsupported,
        /// Client frames must be masked and server frames must not be.
        #[error("WebSocket frame masking does not match role")]
        Masking,
        /// Payload exceeds [`MAX_WS_PAYLOAD_BYTES`].
        #[error("WebSocket frame exceeds maximum size")]
        TooLarge,
    }

    /// Computes RFC 6455 `Sec-WebSocket-Accept` from `Sec-WebSocket-Key`.
    ///
    /// # Example
    ///
    /// ```
    /// use stratum_node_core::ws::accept_key;
    ///
    /// assert_eq!(
    ///     accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
    ///     "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
    /// );
    /// ```
    pub fn accept_key(client_key: &str) -> String {
        let mut input = Vec::with_capacity(client_key.len() + WS_GUID.len());
        input.extend_from_slice(client_key.trim().as_bytes());
        input.extend_from_slice(WS_GUID);
        STANDARD.encode(Sha1::digest(&input))
    }

    /// Returns `true` when `key` is a plausible RFC 6455 `Sec-WebSocket-Key`
    /// (standard base64 of 16 bytes, 24 ASCII characters).
    pub fn is_valid_client_key(key: &str) -> bool {
        let trimmed = key.trim();
        trimmed.len() == 24
            && STANDARD
                .decode(trimmed.as_bytes())
                .is_ok_and(|bytes| bytes.len() == 16)
    }

    /// Whether a WebSocket frame is decoded on the client or server side.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    #[non_exhaustive]
    pub enum Role {
        /// Client reading frames from the server (unmasked).
        Client,
        /// Server reading frames from the client (masked).
        Server,
    }

    /// Encodes a single-frame WebSocket message.
    ///
    /// Pass `Some(mask)` on the client side (RFC 6455 §5.1 requires client
    /// frames to be masked) and `None` on the server side.
    pub fn encode_frame(opcode: Opcode, payload: &[u8], mask: Option<[u8; 4]>) -> Vec<u8> {
        let len = payload.len();
        let mask_bit = if mask.is_some() { 0x80_u8 } else { 0x00_u8 };
        let header_extra = if len < 126 {
            0
        } else if u16::try_from(len).is_ok() {
            2
        } else {
            8
        };
        let mask_len = if mask.is_some() { 4 } else { 0 };
        let mut out = Vec::with_capacity(2 + header_extra + mask_len + len);
        out.push(0x80 | opcode.byte());
        if let Ok(short) = u8::try_from(len) {
            if short < 126 {
                out.push(mask_bit | short);
            } else {
                out.push(mask_bit | 0x7E);
                out.extend_from_slice(&u16::from(short).to_be_bytes());
            }
        } else if let Ok(medium) = u16::try_from(len) {
            out.push(mask_bit | 0x7E);
            out.extend_from_slice(&medium.to_be_bytes());
        } else {
            out.push(mask_bit | 0x7F);
            let long = u64::try_from(len).unwrap_or(u64::MAX);
            out.extend_from_slice(&long.to_be_bytes());
        }
        if let Some(key) = mask {
            out.extend_from_slice(&key);
            for (idx, byte) in payload.iter().enumerate() {
                out.push(byte ^ key[idx % 4]);
            }
        } else {
            out.extend_from_slice(payload);
        }
        out
    }

    /// Attempts to decode one frame from the front of `buf`.
    ///
    /// Returns `Ok(None)` when more bytes are needed. On `Ok(Some((frame, consumed)))`
    /// the caller should drain `consumed` bytes from `buf`.
    ///
    /// # Errors
    ///
    /// Returns [`FrameError`] when the frame violates masking, opcode or size
    /// limits.
    pub fn decode_frame(buf: &[u8], role: Role) -> Result<Option<(Frame, usize)>, FrameError> {
        use std::cmp::Ordering;

        if buf.len() < 2 {
            return Ok(None);
        }
        let b0 = buf[0];
        let b1 = buf[1];
        let fin = (b0 & 0x80) != 0;
        let rsv = b0 & 0x70;
        if !fin || rsv != 0 {
            return Err(FrameError::Unsupported);
        }
        let opcode = Opcode::from_byte(b0 & 0x0F).ok_or(FrameError::Unsupported)?;
        let masked = (b1 & 0x80) != 0;
        let expect_masked = matches!(role, Role::Server);
        if masked != expect_masked {
            return Err(FrameError::Masking);
        }
        let len_code = b1 & 0x7F;
        let (payload_len, mut offset) = match len_code.cmp(&126) {
            Ordering::Less => (usize::from(len_code), 2usize),
            Ordering::Equal => {
                if buf.len() < 4 {
                    return Ok(None);
                }
                let n = u16::from_be_bytes([buf[2], buf[3]]);
                (usize::from(n), 4usize)
            }
            Ordering::Greater => {
                if buf.len() < 10 {
                    return Ok(None);
                }
                let n = u64::from_be_bytes([
                    buf[2], buf[3], buf[4], buf[5], buf[6], buf[7], buf[8], buf[9],
                ]);
                let n = usize::try_from(n).map_err(|_| FrameError::TooLarge)?;
                (n, 10usize)
            }
        };
        if payload_len > MAX_WS_PAYLOAD_BYTES {
            return Err(FrameError::TooLarge);
        }
        let mask_key = if masked {
            if buf.len() < offset + 4 {
                return Ok(None);
            }
            let key = [
                buf[offset],
                buf[offset + 1],
                buf[offset + 2],
                buf[offset + 3],
            ];
            offset += 4;
            Some(key)
        } else {
            None
        };
        let Some(total) = offset.checked_add(payload_len) else {
            return Err(FrameError::TooLarge);
        };
        if buf.len() < total {
            return Ok(None);
        }
        let mut payload = buf[offset..total].to_vec();
        if let Some(key) = mask_key {
            for (idx, byte) in payload.iter_mut().enumerate() {
                *byte ^= key[idx % 4];
            }
        }
        Ok(Some((Frame { opcode, payload }, total)))
    }
}

#[cfg(test)]
mod tests {
    use super::ws::{
        accept_key, decode_frame, encode_frame, is_valid_client_key, FrameError, Opcode, Role,
    };
    use super::{
        clamp_term_size, format_browser_ws_protocols, is_valid_session_name,
        parse_browser_ws_ticket, AttachControl, AttachRequest, AttachTicketResponse,
        ATTACH_WS_SUBPROTOCOL, ATTACH_WS_TICKET_PREFIX,
    };

    const TICKET: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn answer(reused: &str) -> String {
        format!(
            r#"{{"ticket":"{TICKET}","expires_at":1800000000,"slot":"slot0","session":"main"{reused}}}"#
        )
    }

    /// An answer from an alpha.23 node has no `reused` key: it reads as
    /// unknown, not as `false`.
    #[test]
    fn an_attach_answer_without_reused_reads_as_unknown() {
        let read: AttachTicketResponse = serde_json::from_str(&answer("")).expect("parses");
        assert_eq!(read.reused, None);
    }

    #[test]
    fn an_attach_answer_carries_reused_true_and_false() {
        for (text, want) in [(r#","reused":true"#, true), (r#","reused":false"#, false)] {
            let read: AttachTicketResponse = serde_json::from_str(&answer(text)).expect("parses");
            assert_eq!(read.reused, Some(want), "{text}");
            let back = serde_json::to_value(&read).expect("serialises");
            assert_eq!(back["reused"], want, "{text}");
        }
    }

    /// The key is left out when unknown, so a serialised answer from this
    /// type is byte for byte what an older node sent, and an older client
    /// (this type before the field) ignores the key when it is there.
    #[test]
    fn an_unknown_reused_is_left_out_of_the_json() {
        let read: AttachTicketResponse = serde_json::from_str(&answer("")).expect("parses");
        let value = serde_json::to_value(&read).expect("serialises");
        assert!(value.get("reused").is_none(), "{value}");
        let with_null: AttachTicketResponse =
            serde_json::from_str(&answer(r#","reused":null"#)).expect("null is unknown too");
        assert_eq!(with_null.reused, None);
    }

    #[test]
    fn rfc6455_accept_key_vector() {
        let key = "dGhlIHNhbXBsZSBub25jZQ==";
        assert!(is_valid_client_key(key), "RFC 6455 example key is valid");
        assert_eq!(
            accept_key(key),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=",
            "accept key matches RFC 6455 §1.3"
        );
    }

    #[test]
    fn ws_frame_roundtrip_masked_and_unmasked() {
        let payload = vec![0x42u8; 300];
        let mask = [0x11, 0x22, 0x33, 0x44];
        let encoded = encode_frame(Opcode::Binary, &payload, Some(mask));
        let (frame, consumed) = decode_frame(&encoded, Role::Server)
            .expect("decode masked frame")
            .expect("complete frame");
        assert_eq!(consumed, encoded.len(), "consumed entire buffer");
        assert_eq!(frame.opcode, Opcode::Binary, "opcode preserved");
        assert_eq!(frame.payload, payload, "payload unmasked accurately");

        assert_eq!(
            decode_frame(&encoded, Role::Client),
            Err(FrameError::Masking),
            "masked frame refused when unmasked expected"
        );

        let text = serde_json::to_vec(&AttachControl::Resize {
            cols: 120,
            rows: 40,
        })
        .expect("serialise resize");
        let server_frame = encode_frame(Opcode::Text, &text, None);
        let (decoded, used) = decode_frame(&server_frame, Role::Client)
            .expect("decode unmasked frame")
            .expect("complete frame");
        assert_eq!(used, server_frame.len(), "consumed entire server frame");
        assert_eq!(decoded.opcode, Opcode::Text, "text opcode preserved");
        assert_eq!(decoded.payload, text, "text payload preserved");
    }

    #[test]
    fn session_name_and_term_size_validation() {
        assert!(is_valid_session_name("main"), "default session name valid");
        assert!(is_valid_session_name("dev-1_a"), "alnum with - and _ valid");
        assert!(!is_valid_session_name(""), "empty invalid");
        assert!(!is_valid_session_name("-bad"), "leading hyphen invalid");
        assert!(!is_valid_session_name("Bad"), "uppercase invalid");
        assert!(!is_valid_session_name("a/b"), "slash invalid");
        assert_eq!(
            clamp_term_size(0, 0),
            (80, 24),
            "zeros fall back to default"
        );
        assert_eq!(clamp_term_size(5000, 99), (1000, 99), "oversize clamped");
        let req = AttachRequest::default();
        assert_eq!(req.session, "main", "default session name");
    }

    #[test]
    fn browser_ws_ticket_roundtrip_and_refusals() {
        let ticket = "0123456789abcdef".repeat(4);
        let protocols = format_browser_ws_protocols(&ticket).expect("valid ticket");
        assert_eq!(protocols[0], ATTACH_WS_SUBPROTOCOL);
        assert_eq!(protocols[1], format!("{ATTACH_WS_TICKET_PREFIX}{ticket}"));
        let header = protocols.join(", ");
        assert_eq!(parse_browser_ws_ticket(&header), Some(ticket.as_str()));
        let reversed = format!("{}, {}", protocols[1], protocols[0]);
        assert_eq!(parse_browser_ws_ticket(&reversed), Some(ticket.as_str()));

        // Refusals: missing protocol, wrong case, short ticket, duplicate, extra token, empty.
        assert_eq!(parse_browser_ws_ticket(&protocols[1]), None);
        assert_eq!(parse_browser_ws_ticket(ATTACH_WS_SUBPROTOCOL), None);
        assert_eq!(
            parse_browser_ws_ticket(&format!(
                "{ATTACH_WS_SUBPROTOCOL}, {ATTACH_WS_TICKET_PREFIX}{}",
                ticket.to_uppercase()
            )),
            None
        );
        assert_eq!(
            parse_browser_ws_ticket(&format!("{header}, extra.proto")),
            None
        );
        assert_eq!(
            parse_browser_ws_ticket(&format!("{header}, {ATTACH_WS_SUBPROTOCOL}")),
            None
        );
        assert_eq!(format_browser_ws_protocols("short"), None);
    }
}
