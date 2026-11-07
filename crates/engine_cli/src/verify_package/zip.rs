//! Just enough ZIP to audit APKs and bundles: the central directory (names and
//! storage methods) and the bytes of stored entries. No ZIP64, no decompression.
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
};

pub(crate) struct Entry {
    pub name: String,
    /// 0 is stored; anything else is compressed.
    pub method: u16,
    size: u64,
    header_offset: u64,
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}
fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

pub(crate) fn entries(file: &mut File) -> Result<Vec<Entry>, String> {
    let io = |e: std::io::Error| e.to_string();
    let length = file.metadata().map_err(io)?.len();
    let tail_len = length.min(22 + 65535);
    file.seek(SeekFrom::Start(length - tail_len)).map_err(io)?;
    let mut tail = vec![0; tail_len as usize];
    file.read_exact(&mut tail).map_err(io)?;
    let eocd = (0..tail.len().saturating_sub(21))
        .rev()
        .find(|&i| u32_at(&tail, i) == 0x0605_4b50)
        .ok_or("not a ZIP archive")?;
    let count = u16_at(&tail, eocd + 10) as usize;
    let (size, offset) = (u32_at(&tail, eocd + 12), u32_at(&tail, eocd + 16));
    if count == 0xFFFF || size == u32::MAX || offset == u32::MAX {
        return Err("ZIP64 archives are not supported".into());
    }
    if u64::from(offset) + u64::from(size) > length || size > 64 * 1024 * 1024 {
        return Err("ZIP central directory is out of bounds".into());
    }
    file.seek(SeekFrom::Start(u64::from(offset))).map_err(io)?;
    let mut directory = vec![0; size as usize];
    file.read_exact(&mut directory).map_err(io)?;
    let (mut found, mut at) = (Vec::with_capacity(count), 0);
    while at < directory.len() {
        if directory.len() < at + 46 || u32_at(&directory, at) != 0x0201_4b50 {
            return Err("ZIP central directory is malformed".into());
        }
        let (name_len, extra_len, comment_len) = (
            u16_at(&directory, at + 28) as usize,
            u16_at(&directory, at + 30) as usize,
            u16_at(&directory, at + 32) as usize,
        );
        let name = directory
            .get(at + 46..at + 46 + name_len)
            .ok_or("ZIP entry name is out of bounds")?;
        found.push(Entry {
            name: String::from_utf8_lossy(name).into_owned(),
            method: u16_at(&directory, at + 10),
            size: u64::from(u32_at(&directory, at + 24)),
            header_offset: u64::from(u32_at(&directory, at + 42)),
        });
        at += 46 + name_len + extra_len + comment_len;
    }
    Ok(found)
}

/// The bytes of a stored entry.
pub(crate) fn read_stored(file: &mut File, entry: &Entry) -> Result<Vec<u8>, String> {
    let io = |e: std::io::Error| e.to_string();
    if entry.method != 0 {
        return Err(format!("{} is compressed", entry.name));
    }
    file.seek(SeekFrom::Start(entry.header_offset))
        .map_err(io)?;
    let mut header = [0; 30];
    file.read_exact(&mut header).map_err(io)?;
    if u32_at(&header, 0) != 0x0403_4b50 {
        return Err(format!("{} has no local header", entry.name));
    }
    let skip = u64::from(u16_at(&header, 26)) + u64::from(u16_at(&header, 28));
    file.seek(SeekFrom::Current(skip as i64)).map_err(io)?;
    let mut bytes = vec![0; entry.size as usize];
    file.read_exact(&mut bytes).map_err(io)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// Hand-built archive: one stored and one "deflated" entry (method field only).
    fn archive() -> Vec<u8> {
        let mut out = Vec::new();
        let mut directory = Vec::new();
        for (name, method, data) in [
            ("lib/a.so", 0u16, &b"ELF!"[..]),
            ("assets/b.json", 8u16, b"zz"),
        ] {
            let offset = out.len() as u32;
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&[20, 0, 0, 0]);
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&[0; 8]);
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&[0, 0]);
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(data);
            directory.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            directory.extend_from_slice(&[20, 0, 20, 0, 0, 0]);
            directory.extend_from_slice(&method.to_le_bytes());
            directory.extend_from_slice(&[0; 8]);
            directory.extend_from_slice(&(data.len() as u32).to_le_bytes());
            directory.extend_from_slice(&(data.len() as u32).to_le_bytes());
            directory.extend_from_slice(&(name.len() as u16).to_le_bytes());
            directory.extend_from_slice(&[0; 12]);
            directory.extend_from_slice(&offset.to_le_bytes());
            directory.extend_from_slice(name.as_bytes());
        }
        let start = out.len() as u32;
        out.extend_from_slice(&directory);
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&(directory.len() as u32).to_le_bytes());
        out.extend_from_slice(&start.to_le_bytes());
        out.extend_from_slice(&[0, 0]);
        out
    }

    #[test]
    fn central_directory_reports_names_methods_and_stored_bytes() {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(&archive()).unwrap();
        let found = entries(&mut file).unwrap();
        let summary: Vec<_> = found.iter().map(|e| (e.name.as_str(), e.method)).collect();
        assert_eq!(summary, [("lib/a.so", 0), ("assets/b.json", 8)]);
        assert_eq!(read_stored(&mut file, &found[0]).unwrap(), b"ELF!");
        assert!(read_stored(&mut file, &found[1]).is_err());
    }
}
