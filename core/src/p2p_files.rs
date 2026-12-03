//! Bounded file transport for an ordered, reliable P2P data channel.
//!
//! The offer (including its secret key and nonce), and the acceptance referencing
//! its UUID, must travel in authenticated E2EE control messages, not on the data
//! channel. This module does not authenticate peers or establish their connection.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::error::{Error, Result};
use crate::files::{self, StreamEncryptor};
use crate::keys::random_bytes;

/// Conservative binary payload size even on WebRTC implementations limited to
/// 16 KiB per SCTP message. Transport backpressure is handled by the adapter.
pub const FRAME_BYTES: usize = 16 * 1024;
/// Separate from the server-attachment limit; this data never goes to the API.
pub const MAX_PLAINTEXT_BYTES: u64 = 32 << 30;

fn ciphertext_size(plaintext_size: u64) -> Result<u64> {
    if plaintext_size > MAX_PLAINTEXT_BYTES {
        return Err(Error::Invalid("P2P file exceeds 32 GiB".into()));
    }
    // STREAM always authenticates a final chunk, including for an empty file.
    let chunks = plaintext_size.div_ceil(files::CHUNK as u64).max(1);
    Ok(plaintext_size + chunks * 16)
}

fn corrupt() -> Error {
    Error::Crypto("Invalid or incomplete P2P file transfer".into())
}

/// Metadata bound by the caller to the conversation and the intended devices.
/// Do not put secret material into logs, SDP, or a cleartext transport message.
pub struct FileOffer {
    id: Uuid,
    plaintext_size: u64,
    ciphertext_size: u64,
    digest: [u8; 32],
    key: Zeroizing<[u8; 32]>,
    nonce: [u8; 19],
}

impl FileOffer {
    /// Decode only after the control message's E2EE sender has been authenticated.
    pub fn from_e2ee(
        id: Uuid,
        plaintext_size: u64,
        digest: [u8; 32],
        key: Zeroizing<[u8; 32]>,
        nonce: [u8; 19],
    ) -> Result<Self> {
        if id.is_nil() {
            return Err(corrupt());
        }
        Ok(Self {
            id,
            plaintext_size,
            ciphertext_size: ciphertext_size(plaintext_size)?,
            digest,
            key,
            nonce,
        })
    }

    pub fn id(&self) -> Uuid {
        self.id
    }
    pub fn plaintext_size(&self) -> u64 {
        self.plaintext_size
    }
    pub fn ciphertext_size(&self) -> u64 {
        self.ciphertext_size
    }
    pub fn ciphertext_digest(&self) -> &[u8; 32] {
        &self.digest
    }

    /// Access for encoding the authenticated E2EE offer, never for transport.
    pub fn e2ee_material(&self) -> (&[u8; 32], &[u8; 19]) {
        (&self.key, &self.nonce)
    }

    /// Call only after explicit receiver approval. Supply fresh, empty, private
    /// staging opened for both reading and writing, or the transfer is rejected.
    pub fn accept<W: Read + Write + Seek>(self, mut staging: W) -> Result<Receiver<W>> {
        if staging.seek(SeekFrom::End(0))? != 0 {
            return Err(Error::Invalid("P2P staging must be empty".into()));
        }
        Ok(Receiver {
            offer: self,
            staging,
            digest: Sha256::new(),
            count: 0,
            failed: false,
        })
    }
}

struct HashWriter<'a, W> {
    destination: W,
    digest: &'a mut Sha256,
}

impl<W: Write> Write for HashWriter<'_, W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let n = self.destination.write(data)?;
        self.digest.update(&data[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.destination.flush()
    }
}

/// Stage encrypted data into a fresh private destination. No offer is returned
/// if the source differs from its declared size. Delete the staging on failure.
pub fn prepare(
    mut plaintext: impl Read,
    plaintext_size: u64,
    ciphertext: impl Write,
) -> Result<FileOffer> {
    let size = ciphertext_size(plaintext_size)?;
    let key = Zeroizing::new(random_bytes::<32>());
    let nonce = random_bytes::<19>();
    let mut digest = Sha256::new();
    let mut writer = StreamEncryptor::new(
        HashWriter {
            destination: ciphertext,
            digest: &mut digest,
        },
        &key,
        &nonce,
    );
    let consumed = io::copy(&mut plaintext.by_ref().take(plaintext_size), &mut writer)?;
    if consumed != plaintext_size || plaintext.read(&mut [0u8; 1])? != 0 {
        return Err(Error::Invalid("P2P file changed while preparing it".into()));
    }
    writer.finish()?;
    Ok(FileOffer {
        id: Uuid::new_v4(),
        plaintext_size,
        ciphertext_size: size,
        digest: digest.finalize().into(),
        key,
        nonce,
    })
}

/// Emit frames only after an E2EE acceptance from the intended receiving
/// device, passing the UUID from that message as accepted_id. emit must apply
/// channel backpressure; any error aborts the transfer.
pub fn send_frames(
    offer: &FileOffer,
    accepted_id: Uuid,
    mut ciphertext: impl Read,
    mut emit: impl FnMut(&[u8]) -> Result<()>,
) -> Result<()> {
    if accepted_id != offer.id {
        return Err(corrupt());
    }
    let mut buf = vec![0u8; FRAME_BYTES];
    let mut remaining = offer.ciphertext_size;
    while remaining > 0 {
        let n = remaining.min(FRAME_BYTES as u64) as usize;
        ciphertext.read_exact(&mut buf[..n])?;
        emit(&buf[..n])?;
        remaining -= n as u64;
    }
    if ciphertext.read(&mut [0u8; 1])? != 0 {
        return Err(corrupt());
    }
    Ok(())
}

pub struct Receiver<W: Read + Write + Seek> {
    offer: FileOffer,
    staging: W,
    digest: Sha256,
    count: u64,
    failed: bool,
}

impl<W: Read + Write + Seek> Receiver<W> {
    /// Consume one binary message. Any invalid or failed write poisons the
    /// receiver, even if a transport adapter wrongly attempts to continue.
    pub fn push_frame(&mut self, frame: &[u8]) -> Result<()> {
        if self.failed
            || frame.is_empty()
            || frame.len() > FRAME_BYTES
            || frame.len() as u64 > self.offer.ciphertext_size - self.count
        {
            self.failed = true;
            return Err(corrupt());
        }
        if let Err(e) = self.staging.write_all(frame) {
            self.failed = true;
            return Err(e.into());
        }
        self.count += frame.len() as u64;
        self.digest.update(frame);
        Ok(())
    }

    /// Verify the ciphertext from the authenticated offer before decryption.
    /// The caller must pass a private plaintext staging sink and discard it
    /// on error; expose the file only after this method succeeds.
    pub fn finish(mut self, mut plaintext_staging: impl Write) -> Result<()> {
        if self.failed
            || self.count != self.offer.ciphertext_size
            || <[u8; 32]>::from(self.digest.finalize()) != self.offer.digest
        {
            return Err(corrupt());
        }
        self.staging.flush()?;
        self.staging.seek(SeekFrom::Start(0))?;
        decrypt_exact(
            &self.offer,
            self.staging.take(self.offer.ciphertext_size),
            &mut plaintext_staging,
        )
    }
}

fn decrypt_exact(
    offer: &FileOffer,
    ciphertext: impl Read,
    mut plaintext_staging: impl Write,
) -> Result<()> {
    let mut written = 0u64;
    files::decrypt_chunks(ciphertext, &offer.key[..], &offer.nonce, |chunk| {
        written += chunk.len() as u64;
        if written > offer.plaintext_size {
            return Err(corrupt());
        }
        plaintext_staging.write_all(chunk)?;
        Ok(())
    })?;
    if written != offer.plaintext_size {
        return Err(corrupt());
    }
    plaintext_staging.flush()?;
    Ok(())
}

/// A uniquely named app-private temporary file. Maintain one owner until the
/// platform has closed its bounded stream; dropping the owner cancels the data.
pub struct StagedFile {
    path: PathBuf,
    file: Option<File>,
}

impl StagedFile {
    /// Caller supplies the core's private, sweep-on-start temporary directory.
    /// No component of the pathname can come from the peer or document picker.
    pub fn new(private_dir: &Path) -> Result<Self> {
        let path = private_dir.join(format!("p2p-{}.stage", Uuid::new_v4()));
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&path)?;
        Ok(Self {
            path,
            file: Some(file),
        })
    }

    /// The caller can expose this to a local platform streaming worker, never
    /// to the network. The owner must outlive the stream.
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn file(&mut self) -> &mut File {
        self.file.as_mut().expect("stage open until dropped")
    }
}

impl Drop for StagedFile {
    fn drop(&mut self) {
        // Windows cannot reliably remove a file while its handle is still open.
        drop(self.file.take());
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Stage the ciphertext for a private worker, without copying a whole document
/// or any key across the app boundary. The caller retains the offer in Rust.
pub fn prepare_staged(
    private_dir: &Path,
    plaintext: impl Read,
    size: u64,
) -> Result<(FileOffer, StagedFile)> {
    ciphertext_size(size)?;
    let mut staging = StagedFile::new(private_dir)?;
    let offer = prepare(plaintext, size, staging.file())?;
    Ok((offer, staging))
}

struct HashReader<'a, R> {
    source: R,
    digest: &'a mut Sha256,
}

impl<R: Read> Read for HashReader<'_, R> {
    fn read(&mut self, data: &mut [u8]) -> io::Result<usize> {
        let n = self.source.read(data)?;
        self.digest.update(&data[..n]);
        Ok(n)
    }
}

/// Authenticate the exact bytes that are decrypted from an accepted transfer.
/// The bounded platform writer must already have flushed/closed its stream.
/// Neither staging file is published on error, and both are deleted on drop.
pub fn finish_staged(
    private_dir: &Path,
    offer: FileOffer,
    mut ciphertext: StagedFile,
) -> Result<StagedFile> {
    if ciphertext.file().metadata()?.len() != offer.ciphertext_size {
        return Err(corrupt());
    }
    ciphertext.file().seek(SeekFrom::Start(0))?;
    let mut plaintext = StagedFile::new(private_dir)?;
    let mut digest = Sha256::new();
    decrypt_exact(
        &offer,
        HashReader {
            source: ciphertext.file().take(offer.ciphertext_size),
            digest: &mut digest,
        },
        plaintext.file(),
    )?;
    if <[u8; 32]>::from(digest.finalize()) != offer.digest {
        return Err(corrupt());
    }
    Ok(plaintext)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn p2p_private_staging_roundtrip_and_cleanup() {
        let dir = std::env::temp_dir().join(format!("neo-p2p-test-{}", Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let data = vec![231; files::CHUNK + 1];
        let (offer, outgoing) = prepare_staged(&dir, &data[..], data.len() as u64).unwrap();
        let mut received = StagedFile::new(&dir).unwrap();
        io::copy(&mut File::open(outgoing.path()).unwrap(), received.file()).unwrap();
        let received_path = received.path().to_owned();
        let output = finish_staged(&dir, offer, received).unwrap();
        assert_eq!(std::fs::read(output.path()).unwrap(), data);
        assert!(!received_path.exists());
        drop((output, outgoing));

        let (offer, outgoing) = prepare_staged(&dir, &data[..], data.len() as u64).unwrap();
        let mut received = StagedFile::new(&dir).unwrap();
        let mut bytes = std::fs::read(outgoing.path()).unwrap();
        bytes[0] ^= 0x80;
        received.file().write_all(&bytes).unwrap();
        assert!(finish_staged(&dir, offer, received).is_err());
        drop(outgoing);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn p2p_roundtrip_boundaries() {
        for size in [0, 1, files::CHUNK, files::CHUNK + 1, 3 * files::CHUNK] {
            let input: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
            let mut encrypted = Vec::new();
            let sender = prepare(&input[..], size as u64, &mut encrypted).unwrap();
            assert_eq!(sender.ciphertext_size(), encrypted.len() as u64);
            let id = sender.id();
            let (key, nonce) = sender.e2ee_material();
            let offer = FileOffer::from_e2ee(
                id,
                sender.plaintext_size(),
                *sender.ciphertext_digest(),
                Zeroizing::new(*key),
                *nonce,
            )
            .unwrap();
            let mut receiver = offer.accept(Cursor::new(Vec::new())).unwrap();
            send_frames(&sender, id, &encrypted[..], |frame| {
                receiver.push_frame(frame)
            })
            .unwrap();
            let mut output = Vec::new();
            receiver.finish(&mut output).unwrap();
            assert_eq!(output, input);
        }
    }

    #[test]
    fn p2p_rejects_bad_acceptance_and_changed_source() {
        let mut data = Vec::new();
        let offer = prepare(&b"abc"[..], 3, &mut data).unwrap();
        let mut emitted = false;
        assert!(
            send_frames(&offer, Uuid::nil(), &data[..], |_| {
                emitted = true;
                Ok(())
            })
            .is_err()
        );
        assert!(!emitted);
        assert!(prepare(&b"abcd"[..], 3, io::sink()).is_err());
        assert!(prepare(&b"ab"[..], 3, io::sink()).is_err());
        assert!(prepare(&b""[..], MAX_PLAINTEXT_BYTES + 1, io::sink()).is_err());
    }

    #[test]
    fn p2p_rejects_modified_truncated_or_oversized_ciphertext() {
        for variant in 0..4 {
            let mut ct = Vec::new();
            let offer = prepare(&b"abc"[..], 3, &mut ct).unwrap();
            let mut receiver = offer.accept(Cursor::new(Vec::new())).unwrap();
            match variant {
                0 => {
                    ct[0] ^= 1;
                    receiver.push_frame(&ct).unwrap();
                }
                1 => {
                    receiver.push_frame(&ct[..ct.len() - 1]).unwrap();
                }
                2 => {
                    assert!(receiver.push_frame(&[0; FRAME_BYTES + 1]).is_err());
                }
                3 => {
                    receiver.push_frame(&ct).unwrap();
                    assert!(receiver.push_frame(&[0]).is_err());
                }
                _ => unreachable!(),
            }
            let mut output = Vec::new();
            assert!(receiver.finish(&mut output).is_err());
            assert!(output.is_empty());
        }
    }

    #[test]
    fn p2p_authenticates_the_encryption_even_with_the_right_digest() {
        let mut ct = Vec::new();
        let offer = prepare(&b"abc"[..], 3, &mut ct).unwrap();
        let (key, nonce) = offer.e2ee_material();
        let mut wrong = Zeroizing::new(*key);
        wrong[0] ^= 1;
        let offer =
            FileOffer::from_e2ee(offer.id(), 3, *offer.ciphertext_digest(), wrong, *nonce).unwrap();
        let mut receiver = offer.accept(Cursor::new(Vec::new())).unwrap();
        receiver.push_frame(&ct).unwrap();
        let mut output = Vec::new();
        assert!(receiver.finish(&mut output).is_err());
        assert!(output.is_empty());
    }
}
