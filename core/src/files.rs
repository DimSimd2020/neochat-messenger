//! Streaming attachment encryption: XChaCha20-Poly1305 in the STREAM construction
//! (big-endian 32-bit counter, last-block flag) from the RustCrypto `aead` crate.
//! Truncation, reordering and modification of chunks fail authentication.

use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::Path;

use chacha20poly1305::aead::stream::{DecryptorBE32, EncryptorBE32};
use chacha20poly1305::{KeyInit, XChaCha20Poly1305};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::error::{Error, Result};
use crate::keys::random_bytes;

pub const CHUNK: usize = 64 * 1024;
const TAG: usize = 16;
pub const MAX_PLAINTEXT: u64 = 50 << 20;

pub struct Encrypted {
    pub key: [u8; 32],
    pub nonce: [u8; 19],
    pub ciphertext_size: u64,
    pub ciphertext_sha256: [u8; 32],
    pub plaintext_size: u64,
}

fn read_full(r: &mut impl Read, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match r.read(&mut buf[n..])? {
            0 => break,
            k => n += k,
        }
    }
    Ok(n)
}

pub fn encrypt_file(src: &Path, dst: &Path) -> Result<Encrypted> {
    let plaintext_size = std::fs::metadata(src)?.len();
    if plaintext_size > MAX_PLAINTEXT {
        return Err(Error::Invalid("Файл больше 50 МиБ".into()));
    }
    let key = random_bytes::<32>();
    let nonce = random_bytes::<19>();
    encrypt_with(src, dst, key, nonce)
}

/// Same STREAM encryption with a caller-supplied key and no size limit (history backups).
pub fn encrypt_with(src: &Path, dst: &Path, key: [u8; 32], nonce: [u8; 19]) -> Result<Encrypted> {
    let plaintext_size = std::fs::metadata(src)?.len();
    let aead = XChaCha20Poly1305::new((&key).into());
    let mut enc = Some(EncryptorBE32::from_aead(aead, (&nonce).into()));
    let mut input = BufReader::new(File::open(src)?);
    let mut out = BufWriter::new(File::create(dst)?);
    let mut hash = Sha256::new();
    let mut total = 0u64;
    let mut cur = vec![0u8; CHUNK];
    let mut next = vec![0u8; CHUNK];
    let mut n = read_full(&mut input, &mut cur)?;
    loop {
        let m = read_full(&mut input, &mut next)?;
        let last = m == 0;
        let fail = |_| Error::Crypto("Ошибка шифрования файла".into());
        let ct = if last {
            enc.take().expect("encryptor").encrypt_last(&cur[..n]).map_err(fail)?
        } else {
            enc.as_mut().expect("encryptor").encrypt_next(&cur[..n]).map_err(fail)?
        };
        hash.update(&ct);
        out.write_all(&ct)?;
        total += ct.len() as u64;
        if last {
            break;
        }
        std::mem::swap(&mut cur, &mut next);
        n = m;
    }
    out.flush()?;
    out.get_ref().sync_all()?;
    Ok(Encrypted { key, nonce, ciphertext_size: total, ciphertext_sha256: hash.finalize().into(), plaintext_size })
}

/// Streaming XChaCha20-Poly1305 STREAM writer; never buffers more than one 64 KiB chunk.
pub(crate) struct StreamEncryptor<W: Write> {
    out: W,
    enc: Option<EncryptorBE32<XChaCha20Poly1305>>,
    buf: Zeroizing<Vec<u8>>,
}

impl<W: Write> StreamEncryptor<W> {
    pub fn new(out: W, key: &[u8; 32], nonce: &[u8; 19]) -> Self {
        let aead = XChaCha20Poly1305::new(key.into());
        Self {
            out,
            enc: Some(EncryptorBE32::from_aead(aead, nonce.into())),
            buf: Zeroizing::new(Vec::with_capacity(CHUNK)),
        }
    }

    pub fn finish(mut self) -> Result<()> {
        let ct = self
            .enc
            .take()
            .expect("encryptor")
            .encrypt_last(&self.buf[..])
            .map_err(|_| Error::Crypto("Ошибка шифрования файла".into()))?;
        self.out.write_all(&ct)?;
        self.out.flush()?;
        Ok(())
    }
}

impl<W: Write> Write for StreamEncryptor<W> {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.buf.extend_from_slice(data);
        while self.buf.len() > CHUNK {
            let ct = self
                .enc
                .as_mut()
                .expect("encryptor")
                .encrypt_next(&self.buf[..CHUNK])
                .map_err(|_| std::io::Error::other("encrypt"))?;
            self.out.write_all(&ct)?;
            let rem = self.buf.len() - CHUNK;
            self.buf.copy_within(CHUNK.., 0);
            self.buf.truncate(rem);
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.out.flush()
    }
}

/// Decrypts to `dst`; on any failure the partial output is removed.
pub fn decrypt_file(src: &Path, dst: &Path, key: &[u8], nonce: &[u8]) -> Result<()> {
    decrypt_reader(BufReader::new(File::open(src)?), dst, key, nonce)
}

pub(crate) fn decrypt_reader(input: impl Read, dst: &Path, key: &[u8], nonce: &[u8]) -> Result<()> {
    let res = decrypt_inner(input, dst, key, nonce);
    if res.is_err() {
        let _ = std::fs::remove_file(dst);
    }
    res
}

pub(crate) fn decrypt_chunks(mut input: impl Read, key: &[u8], nonce: &[u8], mut on_chunk: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
    let bad = || Error::Crypto("Файл повреждён или изменён".into());
    let key: [u8; 32] = key.try_into().map_err(|_| bad())?;
    let nonce: [u8; 19] = nonce.try_into().map_err(|_| bad())?;
    let aead = XChaCha20Poly1305::new((&key).into());
    let mut dec = Some(DecryptorBE32::from_aead(aead, (&nonce).into()));
    let mut cur = Zeroizing::new(vec![0u8; CHUNK + TAG]);
    let mut next = Zeroizing::new(vec![0u8; CHUNK + TAG]);
    let mut n = read_full(&mut input, &mut cur)?;
    if n < TAG {
        return Err(bad());
    }
    loop {
        let m = read_full(&mut input, &mut next)?;
        if m == 0 {
            let pt = Zeroizing::new(dec.take().expect("decryptor").decrypt_last(&cur[..n]).map_err(|_| bad())?);
            on_chunk(&pt)?;
            break;
        }
        if n != CHUNK + TAG {
            return Err(bad());
        }
        let pt = Zeroizing::new(dec.as_mut().expect("decryptor").decrypt_next(&cur[..n]).map_err(|_| bad())?);
        on_chunk(&pt)?;
        std::mem::swap(&mut cur, &mut next);
        n = m;
    }
    Ok(())
}

fn decrypt_inner(input: impl Read, dst: &Path, key: &[u8], nonce: &[u8]) -> Result<()> {
    let mut out = BufWriter::new(File::create(dst)?);
    decrypt_chunks(input, key, nonce, |pt| {
        out.write_all(pt)?;
        Ok(())
    })?;
    out.flush()?;
    out.get_ref().sync_all()?;
    Ok(())
}

pub fn sha256_file(p: &Path) -> Result<[u8; 32]> {
    let mut f = BufReader::new(File::open(p)?);
    let mut h = Sha256::new();
    let mut buf = vec![0u8; CHUNK];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().into())
}

/// Keeps only a safe file name: no separators, no traversal, bounded length.
pub fn safe_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| if c.is_control() || "/\\:*?\"<>|".contains(c) { '_' } else { c })
        .collect();
    let trimmed = cleaned.trim().trim_start_matches('.').trim();
    let mut s: String = trimmed.chars().take(120).collect();
    if s.is_empty() {
        s = "file".into();
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(size: usize) {
        let dir = std::env::temp_dir().join(format!("nc-files-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("a");
        let data: Vec<u8> = (0..size).map(|i| (i * 31 % 251) as u8).collect();
        std::fs::write(&src, &data).unwrap();
        let enc = encrypt_file(&src, &dir.join("a.enc")).unwrap();
        assert_eq!(sha256_file(&dir.join("a.enc")).unwrap(), enc.ciphertext_sha256);
        decrypt_file(&dir.join("a.enc"), &dir.join("a.out"), &enc.key, &enc.nonce).unwrap();
        assert_eq!(std::fs::read(dir.join("a.out")).unwrap(), data);

        // Truncating one whole chunk or a byte must fail, never yield a shorter file.
        let ct = std::fs::read(dir.join("a.enc")).unwrap();
        if ct.len() > CHUNK + TAG {
            std::fs::write(dir.join("t.enc"), &ct[..CHUNK + TAG]).unwrap();
            assert!(decrypt_file(&dir.join("t.enc"), &dir.join("t.out"), &enc.key, &enc.nonce).is_err());
            assert!(!dir.join("t.out").exists());
        }
        let mut flipped = ct.clone();
        flipped[0] ^= 1;
        std::fs::write(dir.join("f.enc"), &flipped).unwrap();
        assert!(decrypt_file(&dir.join("f.enc"), &dir.join("f.out"), &enc.key, &enc.nonce).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn file_roundtrip_and_tamper() {
        for size in [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 3 * CHUNK + 17] {
            roundtrip(size);
        }
    }

    #[test]
    fn files_over_the_limit_are_refused_before_reading() {
        let dir = std::env::temp_dir().join(format!("nc-files-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let big = dir.join("big");
        std::fs::File::create(&big).unwrap().set_len(MAX_PLAINTEXT + 1).unwrap();
        assert!(encrypt_file(&big, &dir.join("big.enc")).is_err());
        assert!(!dir.join("big.enc").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn names_are_sanitized() {
        assert_eq!(safe_name("../../etc/passwd"), "_.._etc_passwd");
        assert_eq!(safe_name("..\\x.exe"), "_x.exe");
        assert_eq!(safe_name(""), "file");
    }
}
