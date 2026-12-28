//! Text, path and URI helpers shared by the language server.

use std::path::{Path, PathBuf};
use std::str::FromStr;

/// Converts a byte offset in `source` (UTF-8) to an LSP position (UTF-16 column).
pub fn byte_to_position(source: &str, byte: usize) -> lsp_types::Position {
    let mut byte = byte.min(source.len());
    while byte > 0 && !source.is_char_boundary(byte) {
        byte -= 1;
    }
    let before = &source[..byte];
    let line = before.bytes().filter(|&b| b == b'\n').count() as u32;
    let line_start = before.rfind('\n').map(|i| i + 1).unwrap_or(0);
    let character = before[line_start..].encode_utf16().count() as u32;
    lsp_types::Position::new(line, character)
}

/// Converts an LSP position (line, UTF-16 column) to a byte offset in `source`.
pub fn position_to_byte(source: &str, position: lsp_types::Position) -> usize {
    let mut line_start = 0usize;
    for _ in 0..position.line {
        match source[line_start..].find('\n') {
            Some(index) => line_start += index + 1,
            None => return source.len(),
        }
    }
    let line_end = source[line_start..]
        .find('\n')
        .map(|index| line_start + index)
        .unwrap_or(source.len());
    let line = &source[line_start..line_end];
    let mut utf16 = 0u32;
    for (index, ch) in line.char_indices() {
        if utf16 >= position.character {
            return line_start + index;
        }
        utf16 += ch.len_utf16() as u32;
    }
    line_end
}

/// Decodes CAPL file bytes: UTF-8 when valid, otherwise GBK (common for CAPL
/// sources saved by CANoe on Chinese Windows, marked `/*@!Encoding:936*/`).
pub fn decode(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_string(),
        Err(_) => {
            let (decoded, _, _) = encoding_rs::GBK.decode(bytes);
            decoded.into_owned()
        }
    }
}

pub fn uri_to_path(uri: &lsp_types::Uri) -> Option<PathBuf> {
    url::Url::parse(uri.as_str()).ok()?.to_file_path().ok()
}

pub fn path_to_uri(path: &Path) -> Option<lsp_types::Uri> {
    let url = url::Url::from_file_path(strip_verbatim_prefix(path)).ok()?;
    lsp_types::Uri::from_str(url.as_str()).ok()
}

/// Canonical path used as a map key, so paths coming from client URIs and from
/// directory walks compare equal.
pub fn normalize_key(path: &Path) -> PathBuf {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    strip_verbatim_prefix(&canonical)
}

fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else if let Some(rest) = text.strip_prefix(r"\??\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_roundtrip_with_unicode() {
        let source = "// 你好 😀\nint x = 1;\n";
        let x_byte = source.find('x').unwrap();
        let position = byte_to_position(source, x_byte);
        assert_eq!(position, lsp_types::Position::new(1, 4));
        assert_eq!(position_to_byte(source, position), x_byte);

        let after_emoji = source.find('😀').unwrap() + '😀'.len_utf8();
        let position = byte_to_position(source, after_emoji);
        assert_eq!(
            position.character,
            ("// 你好 😀".encode_utf16().count()) as u32
        );
        assert_eq!(position_to_byte(source, position), after_emoji);
    }

    #[test]
    fn decodes_utf8_and_gbk() {
        assert_eq!(decode("// 你好".as_bytes()), "// 你好");
        // GBK bytes for "// 你好" (C4 E3 BA C3)
        let gbk = [b'/', b'/', b' ', 0xC4, 0xE3, 0xBA, 0xC3];
        assert_eq!(decode(&gbk), "// 你好");
    }
}
