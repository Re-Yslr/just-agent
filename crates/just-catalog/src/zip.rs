//! 最小、只读且防路径穿越的 ZIP 读取器（仅供 `add_zip` 导入 Skill 使用）。
//!
//! 只支持单卷、未加密的 stored（0）与 deflate（8）条目；拒绝 ZIP64、符号链接、
//! 绝对路径、盘符与 `..`。解压有单条目与总量上限，避免压缩炸弹。

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use flate2::read::DeflateDecoder;

pub(crate) const MAX_ARCHIVE_BYTES: usize = 64 * 1024 * 1024;
pub(crate) const MAX_ENTRY_BYTES: usize = 16 * 1024 * 1024;
pub(crate) const MAX_TOTAL_BYTES: usize = 64 * 1024 * 1024;
pub(crate) const MAX_ENTRIES: usize = 2048;

/// 错误分类，映射到 Skill 诊断代码。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ZipErrorKind {
    Corrupt,
    Unsupported,
    TooLarge,
    UnsafePath,
}

/// 带中文说明的 ZIP 错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ZipError {
    pub kind: ZipErrorKind,
    pub message: String,
}

impl ZipError {
    fn corrupt(message: impl Into<String>) -> Self {
        Self { kind: ZipErrorKind::Corrupt, message: message.into() }
    }

    fn unsupported(message: impl Into<String>) -> Self {
        Self { kind: ZipErrorKind::Unsupported, message: message.into() }
    }

    fn too_large(message: impl Into<String>) -> Self {
        Self { kind: ZipErrorKind::TooLarge, message: message.into() }
    }

    fn unsafe_path(message: impl Into<String>) -> Self {
        Self { kind: ZipErrorKind::UnsafePath, message: message.into() }
    }
}

impl std::fmt::Display for ZipError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// 一个已解压的安全条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ZipEntryData {
    pub path: PathBuf,
    pub bytes: Vec<u8>,
    pub is_dir: bool,
}

fn read_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn normalize_entry_path(raw: &str) -> Result<Option<PathBuf>, ZipError> {
    let cleaned = raw.replace('\\', "/");
    if cleaned.is_empty() {
        return Ok(None);
    }
    if cleaned.starts_with('/') || cleaned.contains('\0') {
        return Err(ZipError::unsafe_path(format!("压缩包条目使用绝对路径或空字符：{raw}")));
    }
    let mut components: Vec<&str> = Vec::new();
    for part in cleaned.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return Err(ZipError::unsafe_path(format!("压缩包条目包含路径穿越 ..：{raw}")));
        }
        if part.contains(':') {
            return Err(ZipError::unsafe_path(format!("压缩包条目包含盘符或冒号：{raw}")));
        }
        components.push(part);
    }
    if components.is_empty() {
        return Ok(None);
    }
    if components[0].eq_ignore_ascii_case("__MACOSX") {
        return Ok(None);
    }
    let Some(last) = components.last() else {
        return Ok(None);
    };
    if last.eq_ignore_ascii_case(".DS_Store") || last.eq_ignore_ascii_case("Thumbs.db") {
        return Ok(None);
    }
    let mut path = PathBuf::new();
    for component in components {
        path.push(component);
    }
    Ok(Some(path))
}

fn find_eocd(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 22 {
        return None;
    }
    let min_pos = bytes.len().saturating_sub(22 + 65_535);
    let mut pos = bytes.len() - 22;
    loop {
        if bytes.get(pos..pos + 4) == Some(b"PK\x05\x06") {
            let comment_len = read_u16(bytes, pos + 20).unwrap_or(0) as usize;
            if pos + 22 + comment_len == bytes.len() {
                return Some(pos);
            }
        }
        if pos == min_pos {
            return None;
        }
        pos -= 1;
    }
}

/// 解析整个压缩包并返回所有安全条目（内存上限见常量）。
pub(crate) fn read_entries(bytes: &[u8]) -> Result<Vec<ZipEntryData>, ZipError> {
    if bytes.len() > MAX_ARCHIVE_BYTES {
        return Err(ZipError::too_large(format!(
            "压缩包过大（{} 字节，上限 {MAX_ARCHIVE_BYTES} 字节）",
            bytes.len()
        )));
    }
    let Some(eocd) = find_eocd(bytes) else {
        return Err(ZipError::corrupt("不是有效的 ZIP 压缩包（找不到中央目录）"));
    };
    let disk = read_u16(bytes, eocd + 4).unwrap_or(0);
    let cd_disk = read_u16(bytes, eocd + 6).unwrap_or(0);
    let entries_disk = read_u16(bytes, eocd + 8).unwrap_or(0);
    let entries_total = read_u16(bytes, eocd + 10).unwrap_or(0);
    let cd_size = read_u32(bytes, eocd + 12).unwrap_or(0) as usize;
    let cd_offset = read_u32(bytes, eocd + 16).unwrap_or(0) as usize;
    if disk != 0 || cd_disk != 0 || entries_disk != entries_total {
        return Err(ZipError::unsupported("不支持分卷 ZIP 压缩包"));
    }
    if entries_total == 0xFFFF || cd_size == 0xFFFF_FFFF || cd_offset == 0xFFFF_FFFF {
        return Err(ZipError::unsupported("不支持 ZIP64 压缩包"));
    }
    let entries_total = entries_total as usize;
    if entries_total > MAX_ENTRIES {
        return Err(ZipError::too_large(format!("压缩包条目过多（{entries_total} > {MAX_ENTRIES}）")));
    }
    let cd_end = cd_offset.checked_add(cd_size).ok_or_else(|| ZipError::corrupt("中央目录偏移溢出"))?;
    if cd_end > eocd {
        return Err(ZipError::corrupt("中央目录超出文件边界"));
    }
    let mut cursor = cd_offset;
    let mut entries = Vec::with_capacity(entries_total);
    let mut total_uncompressed = 0usize;
    for _ in 0..entries_total {
        if cursor + 46 > cd_end || bytes.get(cursor..cursor + 4) != Some(b"PK\x01\x02") {
            return Err(ZipError::corrupt("ZIP 中央目录记录损坏"));
        }
        let flags = read_u16(bytes, cursor + 8).unwrap_or(0);
        let method = read_u16(bytes, cursor + 10).unwrap_or(0);
        let crc = read_u32(bytes, cursor + 16).unwrap_or(0);
        let compressed_size = read_u32(bytes, cursor + 20).unwrap_or(0) as usize;
        let uncompressed_size = read_u32(bytes, cursor + 24).unwrap_or(0) as usize;
        let name_len = read_u16(bytes, cursor + 28).unwrap_or(0) as usize;
        let extra_len = read_u16(bytes, cursor + 30).unwrap_or(0) as usize;
        let comment_len = read_u16(bytes, cursor + 32).unwrap_or(0) as usize;
        let disk_start = read_u16(bytes, cursor + 34).unwrap_or(0);
        let external_attr = read_u32(bytes, cursor + 38).unwrap_or(0);
        let local_offset = read_u32(bytes, cursor + 42).unwrap_or(0) as usize;
        let name_start = cursor + 46;
        let name_end = name_start.checked_add(name_len).ok_or_else(|| ZipError::corrupt("条目名长度溢出"))?;
        let next = name_end
            .checked_add(extra_len)
            .and_then(|value| value.checked_add(comment_len))
            .ok_or_else(|| ZipError::corrupt("中央目录条目长度溢出"))?;
        if next > cd_end {
            return Err(ZipError::corrupt("中央目录条目越界"));
        }
        if disk_start != 0 {
            return Err(ZipError::unsupported("不支持分卷 ZIP 条目"));
        }
        let raw_name = String::from_utf8_lossy(&bytes[name_start..name_end]).to_string();
        let normalized = normalize_entry_path(&raw_name)?;
        cursor = next;
        let Some(rel_path) = normalized else {
            continue;
        };
        if flags & 0x1 != 0 {
            return Err(ZipError::unsupported(format!("不支持加密的 ZIP 条目：{}", rel_path.display())));
        }
        if compressed_size == 0xFFFF_FFFF || uncompressed_size == 0xFFFF_FFFF || local_offset == 0xFFFF_FFFF {
            return Err(ZipError::unsupported(format!("不支持 ZIP64 条目：{}", rel_path.display())));
        }
        let unix_mode = (external_attr >> 16) & 0o170000;
        if unix_mode == 0o120000 {
            return Err(ZipError::unsafe_path(format!("压缩包包含符号链接，已拒绝：{}", rel_path.display())));
        }
        let is_dir = raw_name.ends_with('/')
            || raw_name.ends_with('\\')
            || (external_attr & 0x10) != 0
            || unix_mode == 0o040000;
        if is_dir {
            entries.push(ZipEntryData { path: rel_path, bytes: Vec::new(), is_dir: true });
            continue;
        }
        if method != 0 && method != 8 {
            return Err(ZipError::unsupported(format!(
                "不支持的 ZIP 压缩方式 {method}（仅支持存储与 deflate）：{}",
                rel_path.display()
            )));
        }
        if uncompressed_size > MAX_ENTRY_BYTES {
            return Err(ZipError::too_large(format!(
                "ZIP 条目解压后过大：{}（{uncompressed_size} 字节）",
                rel_path.display()
            )));
        }
        total_uncompressed = total_uncompressed.saturating_add(uncompressed_size);
        if total_uncompressed > MAX_TOTAL_BYTES {
            return Err(ZipError::too_large("ZIP 解压后的总大小超过上限"));
        }
        let Some(local_sig) = bytes.get(local_offset..local_offset + 4) else {
            return Err(ZipError::corrupt("ZIP 本地文件头越界"));
        };
        if local_sig != b"PK\x03\x04" {
            return Err(ZipError::corrupt(format!("ZIP 本地文件头损坏：{}", rel_path.display())));
        }
        let local_name_len = read_u16(bytes, local_offset + 26).unwrap_or(0) as usize;
        let local_extra_len = read_u16(bytes, local_offset + 28).unwrap_or(0) as usize;
        let data_start = local_offset
            .checked_add(30)
            .and_then(|value| value.checked_add(local_name_len))
            .and_then(|value| value.checked_add(local_extra_len))
            .ok_or_else(|| ZipError::corrupt("ZIP 数据偏移溢出"))?;
        let data_end =
            data_start.checked_add(compressed_size).ok_or_else(|| ZipError::corrupt("ZIP 数据长度溢出"))?;
        let Some(compressed) = bytes.get(data_start..data_end) else {
            return Err(ZipError::corrupt(format!("ZIP 条目数据越界：{}", rel_path.display())));
        };
        let data = if method == 0 {
            if compressed_size != uncompressed_size {
                return Err(ZipError::corrupt(format!("存储条目大小不一致：{}", rel_path.display())));
            }
            compressed.to_vec()
        } else {
            let mut out = Vec::new();
            DeflateDecoder::new(compressed)
                .take((MAX_ENTRY_BYTES + 1) as u64)
                .read_to_end(&mut out)
                .map_err(|error| ZipError::corrupt(format!("解压失败：{}（{error}）", rel_path.display())))?;
            if out.len() > MAX_ENTRY_BYTES {
                return Err(ZipError::too_large(format!("ZIP 条目解压后过大：{}", rel_path.display())));
            }
            out
        };
        if data.len() != uncompressed_size {
            return Err(ZipError::corrupt(format!("条目大小与声明不符：{}", rel_path.display())));
        }
        if crc32fast::hash(&data) != crc {
            return Err(ZipError::corrupt(format!("CRC 校验失败：{}", rel_path.display())));
        }
        entries.push(ZipEntryData { path: rel_path, bytes: data, is_dir: false });
    }
    Ok(entries)
}

/// 把压缩包安全解压到调用方给的暂存目录（条目路径已校验为相对路径）。
pub(crate) fn extract_to(bytes: &[u8], destination: &Path) -> Result<(), ZipError> {
    let entries = read_entries(bytes)?;
    fs::create_dir_all(destination)
        .map_err(|error| ZipError::corrupt(format!("无法创建暂存目录 {}：{error}", destination.display())))?;
    for entry in entries {
        let target = destination.join(&entry.path);
        if entry.is_dir {
            fs::create_dir_all(&target)
                .map_err(|error| ZipError::corrupt(format!("无法创建目录 {}：{error}", target.display())))?;
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| ZipError::corrupt(format!("无法创建目录 {}：{error}", parent.display())))?;
        }
        fs::write(&target, &entry.bytes)
            .map_err(|error| ZipError::corrupt(format!("无法写入 {}：{error}", target.display())))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::DeflateEncoder;
    use std::io::Write;

    fn build_zip(entries: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::new();
        let mut central: Vec<u8> = Vec::new();
        for (name, data, deflate) in entries {
            let local_offset = out.len() as u32;
            let payload: Vec<u8> = if *deflate {
                let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
                encoder.write_all(data).unwrap();
                encoder.finish().unwrap()
            } else {
                data.to_vec()
            };
            let crc = crc32fast::hash(data);
            out.extend_from_slice(b"PK\x03\x04");
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&(if *deflate { 8u16 } else { 0u16 }).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&payload);
            central.extend_from_slice(b"PK\x01\x02");
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&(if *deflate { 8u16 } else { 0u16 }).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&local_offset.to_le_bytes());
            central.extend_from_slice(name.as_bytes());
        }
        let cd_offset = out.len() as u32;
        let cd_size = central.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(b"PK\x05\x06");
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn reads_stored_and_deflated_entries() {
        let archive = build_zip(&[
            ("skill/SKILL.md", b"---\nname: demo\n---\n", false),
            ("skill/notes.txt", b"hello hello hello hello", true),
        ]);
        let entries = read_entries(&archive).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].path, PathBuf::from("skill").join("SKILL.md"));
        assert_eq!(entries[1].bytes, b"hello hello hello hello");
    }

    #[test]
    fn rejects_traversal_and_corruption() {
        let slip = build_zip(&[("../evil.txt", b"x", false)]);
        assert_eq!(read_entries(&slip).unwrap_err().kind, ZipErrorKind::UnsafePath);
        let absolute = build_zip(&[("/abs.txt", b"x", false)]);
        assert_eq!(read_entries(&absolute).unwrap_err().kind, ZipErrorKind::UnsafePath);
        let mut corrupt = build_zip(&[("a.txt", b"hello", false)]);
        corrupt[38] ^= 0xFF;
        assert!(read_entries(&corrupt).is_err());
        assert!(read_entries(b"not a zip at all").is_err());
    }
}
