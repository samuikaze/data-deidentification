//! 逆向轉換檔：檔頭加上逐筆附加的紀錄，每筆寫入後同步到磁碟

use std::fs::{File, OpenOptions};
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};

use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::IoContext;
use crate::rules::Rule;
use crate::text::Encoding;
use crate::{Error, Result};

const MAGIC: &[u8; 8] = b"DEIDMAP1";
const HEADER_LEN: usize = 8 + 1 + 16 + 12;
const MEMORY_KIB: u32 = 64 * 1024;
const ITERATIONS: u32 = 3;
const LANES: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobRecord {
    pub rules: Vec<Rule>,
    pub in_place: bool,
    pub single_file: bool,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HitRecord {
    pub out_offset: u64,
    pub original: Vec<u8>,
    pub replaced: Vec<u8>,
    pub before: Vec<u8>,
    pub after: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileRecord {
    /// 相對路徑，一律以 `/` 分隔
    pub path: String,
    pub new_path: String,
    pub encoding: Encoding,
    pub source_hash: [u8; 32],
    pub output_hash: [u8; 32],
    pub hits: Vec<HitRecord>,
}

/// 更名操作：`path` 為原始相對路徑，`new_name` 為新的最後一段名稱
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Rename {
    pub path: String,
    pub new_name: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Record {
    Job(JobRecord),
    /// 依執行順序排列（由最深層開始）
    Renames(Vec<Rename>),
    File(FileRecord),
    End {
        files: u64,
    },
}

fn derive_cipher(password: &str, salt: &[u8], cost: [u32; 3]) -> Result<XChaCha20Poly1305> {
    // 限制成本參數，避免遭竄改的檔頭耗盡記憶體
    if cost[0] > 1024 * 1024 || cost[1] > 16 || cost[2] > 16 {
        return Err(Error::BadMap);
    }
    let params = Params::new(cost[0], cost[1], cost[2], Some(32)).map_err(|_| Error::BadMap)?;
    let mut key = [0u8; 32];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, &mut key)
        .map_err(|_| Error::BadMap)?;
    XChaCha20Poly1305::new_from_slice(&key).map_err(|_| Error::BadMap)
}

fn aad(header: &[u8], index: u64) -> Vec<u8> {
    [header, &index.to_le_bytes()].concat()
}

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes)
        .map_err(|e| Error::Io(PathBuf::new(), std::io::Error::other(e.to_string())))?;
    Ok(bytes)
}

pub struct Writer {
    file: File,
    path: PathBuf,
    header: Vec<u8>,
    cipher: Option<XChaCha20Poly1305>,
    index: u64,
}

impl Writer {
    /// 建立新檔；既有檔案不覆蓋，避免遺失先前的還原資訊
    pub fn create(path: &Path, password: Option<&str>) -> Result<Self> {
        if path.exists() {
            return Err(Error::Exists(path.to_path_buf()));
        }
        let salt: [u8; 16] = random()?;
        let cost = [MEMORY_KIB, ITERATIONS, LANES];
        let mut header = MAGIC.to_vec();
        header.push(u8::from(password.is_some()));
        header.extend_from_slice(&salt);
        for value in cost {
            header.extend_from_slice(&value.to_le_bytes());
        }
        let cipher = password
            .map(|p| derive_cipher(p, &salt, cost))
            .transpose()?;
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(path).at(path)?;
        file.write_all(&header).at(path)?;
        Ok(Self {
            file,
            path: path.to_path_buf(),
            header,
            cipher,
            index: 0,
        })
    }

    pub fn append(&mut self, record: &Record) -> Result<()> {
        let plain = postcard::to_allocvec(record).map_err(|_| Error::BadMap)?;
        let body = match &self.cipher {
            Some(cipher) => {
                let nonce: [u8; 24] = random()?;
                let sealed = cipher
                    .encrypt(
                        &XNonce::from(nonce),
                        Payload {
                            msg: &plain,
                            aad: &aad(&self.header, self.index),
                        },
                    )
                    .map_err(|_| Error::BadMap)?;
                [&nonce[..], &sealed].concat()
            }
            None => {
                let digest: [u8; 32] = Sha256::digest(&plain).into();
                [&digest[..], &plain].concat()
            }
        };
        let mut frame = (body.len() as u64).to_le_bytes().to_vec();
        frame.extend_from_slice(&body);
        self.file.write_all(&frame).at(&self.path)?;
        self.file.sync_data().at(&self.path)?;
        self.index += 1;
        Ok(())
    }
}

#[derive(Debug)]
pub struct Contents {
    pub job: JobRecord,
    pub renames: Vec<Rename>,
    pub files: Vec<FileRecord>,
    /// 缺少結束紀錄代表作業未完成
    pub complete: bool,
}

pub fn is_encrypted(path: &Path) -> Result<bool> {
    let mut head = [0u8; 9];
    File::open(path)
        .at(path)?
        .read_exact(&mut head)
        .map_err(|_| Error::BadMap)?;
    if &head[..8] != MAGIC {
        return Err(Error::BadMap);
    }
    Ok(head[8] == 1)
}

pub fn read(path: &Path, password: Option<&str>) -> Result<Contents> {
    let file = File::open(path).at(path)?;
    let mut remaining = file.metadata().at(path)?.len();
    let mut reader = BufReader::new(file);
    let mut header = vec![0u8; HEADER_LEN];
    reader.read_exact(&mut header).map_err(|_| Error::BadMap)?;
    if &header[..8] != MAGIC {
        return Err(Error::BadMap);
    }
    remaining -= HEADER_LEN as u64;
    let cipher = if header[8] == 1 {
        let password = password.ok_or(Error::PasswordRequired)?;
        let mut cost = [0u32; 3];
        for (i, value) in cost.iter_mut().enumerate() {
            let at = 25 + i * 4;
            *value = u32::from_le_bytes(header[at..at + 4].try_into().map_err(|_| Error::BadMap)?);
        }
        Some(derive_cipher(password, &header[9..25], cost)?)
    } else {
        None
    };

    let mut job = None;
    let mut renames = Vec::new();
    let mut files = Vec::new();
    let mut complete = false;
    let mut index = 0u64;
    while remaining >= 8 {
        let mut len = [0u8; 8];
        reader.read_exact(&mut len).at(path)?;
        let len = u64::from_le_bytes(len);
        remaining -= 8;
        if len > remaining {
            break; // 尾端紀錄不完整
        }
        let mut body = vec![0u8; len as usize];
        reader.read_exact(&mut body).at(path)?;
        remaining -= len;
        let plain = match &cipher {
            Some(cipher) => {
                let (nonce, sealed) = body.split_at_checked(24).ok_or(Error::BadMap)?;
                let nonce: [u8; 24] = nonce.try_into().map_err(|_| Error::BadMap)?;
                cipher
                    .decrypt(
                        &XNonce::from(nonce),
                        Payload {
                            msg: sealed,
                            aad: &aad(&header, index),
                        },
                    )
                    .map_err(|_| Error::BadPassword)?
            }
            None => {
                let (digest, plain) = body.split_at_checked(32).ok_or(Error::BadMap)?;
                if Sha256::digest(plain).as_slice() != digest {
                    return Err(Error::BadMap);
                }
                plain.to_vec()
            }
        };
        match postcard::from_bytes(&plain).map_err(|_| Error::BadMap)? {
            Record::Job(j) => job = Some(j),
            Record::Renames(r) => renames = r,
            Record::File(f) => files.push(f),
            Record::End { files: count } => complete = count == files.len() as u64,
        }
        index += 1;
    }
    Ok(Contents {
        job: job.ok_or(Error::BadMap)?,
        renames,
        files,
        complete,
    })
}
