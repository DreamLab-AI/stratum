//! Streaming `age` encryption of large backup parts, such as the pod data
//! archive, to the same post-quantum recipients as the keystore.
//!
//! [`NodeSigner::export_encrypted`](crate::NodeSigner::export_encrypted)
//! buffers a few hundred bytes of key material. A pod archive can be many
//! gigabytes, so it is written through [`ArchiveWriter`] and read back
//! through [`ArchiveReader`] without holding it in memory. The format is
//! plain `age` v1 (binary, not armoured); nothing here invents an envelope.

use std::fmt;
use std::io::{self, Chain, Cursor, Read, Write};

use crate::backup::{
    ExportError, ImportError, PqIdentity, PqRecipient, MAX_BACKUP_CIPHERTEXT_LEN,
    MAX_BACKUP_RECIPIENTS,
};

/// The most header bytes read before `age` parses the header: enough for
/// [`MAX_BACKUP_RECIPIENTS`] post-quantum stanzas and the MAC line.
const MAX_HEADER_LEN: usize = MAX_BACKUP_CIPHERTEXT_LEN;

/// The most stanzas an accepted archive header may hold: one per
/// recipient, plus `age`'s one grease stanza.
const MAX_HEADER_STANZAS: usize = MAX_BACKUP_RECIPIENTS + 1;

/// An `age` encryptor writing ciphertext to `W` as plaintext is written to
/// it. Call [`finish`](Self::finish) to write the final chunk; dropping it
/// without finishing leaves a truncated file that fails to decrypt.
pub struct ArchiveWriter<W: Write> {
    inner: age::stream::StreamWriter<W>,
}

impl<W: Write> fmt::Debug for ArchiveWriter<W> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ArchiveWriter").finish_non_exhaustive()
    }
}

impl<W: Write> ArchiveWriter<W> {
    /// Starts an `age` file on `output`, encrypted to every recipient.
    ///
    /// # Errors
    ///
    /// [`ExportError::NoRecipients`] for an empty list,
    /// [`ExportError::TooManyRecipients`] for more than
    /// [`MAX_BACKUP_RECIPIENTS`], and [`ExportError::Encryption`] when the
    /// header cannot be written.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::{Read as _, Write as _};
    /// use stratum_signer::{ArchiveReader, ArchiveWriter, PqIdentity};
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # use age::secrecy::ExposeSecret as _;
    /// # let generated = age::pq::Identity::generate();
    /// # let secret = generated.to_string().expose_secret().to_owned();
    /// let identity: PqIdentity = secret.parse()?;
    /// let mut writer = ArchiveWriter::new(Vec::new(), &[identity.recipient()])?;
    /// writer.write_all(b"pod data")?;
    /// let ciphertext = writer.finish()?;
    ///
    /// let mut plaintext = Vec::new();
    /// ArchiveReader::new(ciphertext.as_slice(), &identity)?.read_to_end(&mut plaintext)?;
    /// assert_eq!(plaintext, b"pod data");
    /// # Ok(())
    /// # }
    /// ```
    pub fn new(output: W, recipients: &[PqRecipient]) -> Result<Self, ExportError> {
        if recipients.is_empty() {
            return Err(ExportError::NoRecipients);
        }
        if recipients.len() > MAX_BACKUP_RECIPIENTS {
            return Err(ExportError::TooManyRecipients {
                count: recipients.len(),
                max: MAX_BACKUP_RECIPIENTS,
            });
        }
        let encryptor = age::Encryptor::with_recipients(
            recipients
                .iter()
                .map(|recipient| -> &dyn age::Recipient { recipient.inner() }),
        )
        .map_err(|_| ExportError::Encryption)?;
        let inner = encryptor
            .wrap_output(output)
            .map_err(|_| ExportError::Encryption)?;
        Ok(Self { inner })
    }

    /// Writes the last chunk and returns the output.
    ///
    /// # Errors
    ///
    /// Any I/O error from the output.
    pub fn finish(self) -> io::Result<W> {
        self.inner.finish()
    }
}

impl<W: Write> Write for ArchiveWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// An `age` decryptor reading plaintext from ciphertext in `R`.
///
/// Every chunk is authenticated as it is read; a modified or truncated
/// file fails with an I/O error at the point of damage, so a caller must
/// treat everything read before an error as untrusted.
pub struct ArchiveReader<R: Read> {
    inner: age::stream::StreamReader<Chain<Cursor<Vec<u8>>, R>>,
}

impl<R: Read> fmt::Debug for ArchiveReader<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ArchiveReader").finish_non_exhaustive()
    }
}

impl<R: Read> ArchiveReader<R> {
    /// Opens an `age` file written by [`ArchiveWriter`] for `identity`.
    /// The header is read a byte at a time, so pass a buffered reader for a
    /// file.
    ///
    /// The header is read and its stanzas counted before `age` parses it,
    /// so a substituted file cannot make the reader perform more than
    /// [`MAX_BACKUP_RECIPIENTS`] post-quantum decapsulations.
    ///
    /// # Errors
    ///
    /// [`ImportError::TooManyRecipients`] for a header with too many
    /// stanzas, [`ImportError::WrongIdentity`] when `identity` is not a
    /// recipient, and [`ImportError::Corrupt`] when the input is not an
    /// intact `age` header or cannot be read.
    pub fn new(mut input: R, identity: &PqIdentity) -> Result<Self, ImportError> {
        let header = read_header(&mut input)?;
        let decryptor = age::Decryptor::new(Cursor::new(header).chain(input))
            .map_err(|_| ImportError::Corrupt)?;
        let inner = decryptor
            .decrypt(std::iter::once::<&dyn age::Identity>(identity.inner()))
            .map_err(|err| match err {
                age::DecryptError::NoMatchingKeys => ImportError::WrongIdentity,
                _ => ImportError::Corrupt,
            })?;
        Ok(Self { inner })
    }
}

impl<R: Read> Read for ArchiveReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf)
    }
}

/// Reads the header up to the end of its MAC line (`--- …\n`), refusing
/// one longer than [`MAX_HEADER_LEN`] or with more than
/// [`MAX_HEADER_STANZAS`] stanzas. Returns the bytes read.
fn read_header(input: &mut impl Read) -> Result<Vec<u8>, ImportError> {
    let mut header = Vec::with_capacity(4096);
    let mut byte = [0u8; 1];
    let mut mac_line = false;
    loop {
        if header.len() >= MAX_HEADER_LEN {
            return Err(ImportError::Corrupt);
        }
        match input.read(&mut byte) {
            Ok(0) => return Err(ImportError::Corrupt),
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(ImportError::Corrupt),
        }
        header.push(byte[0]);
        if header.ends_with(b"\n--- ") {
            mac_line = true;
        }
        if mac_line && byte[0] == b'\n' {
            break;
        }
    }
    let stanzas = header.windows(4).filter(|w| *w == b"\n-> ").count();
    if stanzas > MAX_HEADER_STANZAS {
        return Err(ImportError::TooManyRecipients {
            count: stanzas,
            max: MAX_HEADER_STANZAS,
        });
    }
    Ok(header)
}
