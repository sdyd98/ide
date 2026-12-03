use std::borrow::Cow;
use std::fmt;
use std::io::{self, Write};
use std::path::Path;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    Cp949,
}

impl Encoding {
    pub fn label(self) -> &'static str {
        match self {
            Encoding::Utf8 => "UTF-8",
            Encoding::Utf8Bom => "UTF-8 BOM",
            Encoding::Utf16Le => "UTF-16 LE",
            Encoding::Utf16Be => "UTF-16 BE",
            Encoding::Cp949 => "CP949",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEnding {
    Lf,
    Crlf,
    Mixed,
}

impl LineEnding {
    pub fn label(self) -> &'static str {
        match self {
            LineEnding::Lf => "LF",
            LineEnding::Crlf => "CRLF",
            LineEnding::Mixed => "혼합",
        }
    }
}

#[derive(Debug)]
struct MixedLines {
    lines: Vec<String>,
    crlf: Vec<bool>,
    crlf_for_new: bool,
}

#[derive(Debug, Clone)]
pub struct TextFormat {
    encoding: Encoding,
    line_ending: LineEnding,
    lossy: bool,
    mixed: Option<Arc<MixedLines>>,
}

impl TextFormat {
    pub fn encoding(&self) -> Encoding {
        self.encoding
    }

    pub fn line_ending(&self) -> LineEnding {
        self.line_ending
    }

    pub fn is_lossy(&self) -> bool {
        self.lossy
    }
}

#[derive(Debug, Clone)]
pub struct Decoded {
    pub text: String,
    pub format: TextFormat,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EncodeError {
    Unmappable { line: usize, ch: char },
    LossySource,
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EncodeError::Unmappable { line, ch } => {
                write!(
                    f,
                    "{line}번째 줄의 '{ch}' 글자는 이 파일의 인코딩으로 저장할 수 없음"
                )
            }
            EncodeError::LossySource => {
                f.write_str("읽을 때 깨진 글자가 생긴 파일이라 저장하지 않음 (원본 보호)")
            }
        }
    }
}

impl std::error::Error for EncodeError {}

#[derive(Debug)]
pub enum SaveError {
    Encode(EncodeError),
    Io(io::Error),
}

impl fmt::Display for SaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SaveError::Encode(e) => write!(f, "저장 실패: {e}"),
            SaveError::Io(e) => write!(f, "저장 실패: {e}"),
        }
    }
}

impl std::error::Error for SaveError {}

impl From<io::Error> for SaveError {
    fn from(e: io::Error) -> Self {
        SaveError::Io(e)
    }
}

impl From<EncodeError> for SaveError {
    fn from(e: EncodeError) -> Self {
        SaveError::Encode(e)
    }
}

pub fn decode(bytes: &[u8]) -> Decoded {
    let (raw, encoding, lossy) = decode_raw(bytes);
    let (text, line_ending, mixed) = normalize_line_endings(&raw);
    Decoded {
        text,
        format: TextFormat {
            encoding,
            line_ending,
            lossy,
            mixed,
        },
    }
}

fn decode_raw(bytes: &[u8]) -> (String, Encoding, bool) {
    if let Some((enc, bom_len)) = encoding_rs::Encoding::for_bom(bytes) {
        let encoding = if enc == encoding_rs::UTF_8 {
            Encoding::Utf8Bom
        } else if enc == encoding_rs::UTF_16LE {
            Encoding::Utf16Le
        } else {
            Encoding::Utf16Be
        };
        let (text, had_errors) = enc.decode_without_bom_handling(&bytes[bom_len..]);
        return (text.into_owned(), encoding, had_errors);
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return (text.to_owned(), Encoding::Utf8, false);
    }
    let (text, had_errors) = encoding_rs::EUC_KR.decode_without_bom_handling(bytes);
    (text.into_owned(), Encoding::Cp949, had_errors)
}

fn normalize_line_endings(raw: &str) -> (String, LineEnding, Option<Arc<MixedLines>>) {
    let crlf_count = raw.matches("\r\n").count();
    let lf_count = raw.matches('\n').count() - crlf_count;
    if crlf_count == 0 {
        return (raw.to_owned(), LineEnding::Lf, None);
    }
    let text = raw.replace("\r\n", "\n");
    if lf_count == 0 {
        return (text, LineEnding::Crlf, None);
    }
    let mut lines = Vec::new();
    let mut crlf = Vec::new();
    for piece in raw.split('\n') {
        match piece.strip_suffix('\r') {
            Some(line) => {
                lines.push(line.to_owned());
                crlf.push(true);
            }
            None => {
                lines.push(piece.to_owned());
                crlf.push(false);
            }
        }
    }
    crlf.pop();
    if let Some(last) = lines.last_mut()
        && raw.ends_with('\r')
    {
        last.push('\r');
    }
    let mixed = MixedLines {
        lines,
        crlf,
        crlf_for_new: crlf_count >= lf_count,
    };
    (text, LineEnding::Mixed, Some(Arc::new(mixed)))
}

pub fn load(path: &Path) -> io::Result<Decoded> {
    Ok(decode(&std::fs::read(path)?))
}

pub fn encode(text: &str, format: &TextFormat) -> Result<Vec<u8>, EncodeError> {
    if format.lossy {
        return Err(EncodeError::LossySource);
    }
    let text = restore_line_endings(text, format);
    let bytes = match format.encoding {
        Encoding::Utf8 => text.into_owned().into_bytes(),
        Encoding::Utf8Bom => {
            let mut out = b"\xEF\xBB\xBF".to_vec();
            out.extend_from_slice(text.as_bytes());
            out
        }
        Encoding::Utf16Le => {
            let mut out = vec![0xFF, 0xFE];
            out.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
            out
        }
        Encoding::Utf16Be => {
            let mut out = vec![0xFE, 0xFF];
            out.extend(text.encode_utf16().flat_map(u16::to_be_bytes));
            out
        }
        Encoding::Cp949 => {
            let (bytes, _, unmappable) = encoding_rs::EUC_KR.encode(&text);
            if unmappable {
                return Err(first_unmappable(&text));
            }
            bytes.into_owned()
        }
    };
    Ok(bytes)
}

fn first_unmappable(text: &str) -> EncodeError {
    let mut buf = [0u8; 4];
    for (i, line) in text.split('\n').enumerate() {
        for ch in line.chars() {
            let (_, _, bad) = encoding_rs::EUC_KR.encode(ch.encode_utf8(&mut buf));
            if bad {
                return EncodeError::Unmappable { line: i + 1, ch };
            }
        }
    }
    EncodeError::Unmappable { line: 0, ch: '?' }
}

fn restore_line_endings<'a>(text: &'a str, format: &TextFormat) -> Cow<'a, str> {
    match (format.line_ending, &format.mixed) {
        (LineEnding::Lf, _) => Cow::Borrowed(text),
        (LineEnding::Crlf, _) => Cow::Owned(text.replace('\n', "\r\n")),
        (LineEnding::Mixed, Some(mixed)) => Cow::Owned(restore_mixed(text, mixed)),
        (LineEnding::Mixed, None) => Cow::Borrowed(text),
    }
}

fn restore_mixed(text: &str, mixed: &MixedLines) -> String {
    let new_lines: Vec<&str> = text.split('\n').collect();
    let old_lines: Vec<&str> = mixed.lines.iter().map(String::as_str).collect();
    let mut crlf_for = vec![mixed.crlf_for_new; new_lines.len()];
    for op in similar::capture_diff_slices(similar::Algorithm::Myers, &old_lines, &new_lines) {
        if let similar::DiffOp::Equal {
            old_index,
            new_index,
            len,
        } = op
        {
            for k in 0..len {
                if let Some(&was_crlf) = mixed.crlf.get(old_index + k) {
                    crlf_for[new_index + k] = was_crlf;
                }
            }
        }
    }
    let mut out = String::with_capacity(text.len() + new_lines.len());
    let last = new_lines.len().saturating_sub(1);
    for (i, line) in new_lines.iter().enumerate() {
        out.push_str(line);
        if i < last {
            out.push_str(if crlf_for[i] { "\r\n" } else { "\n" });
        }
    }
    out
}

pub fn save(path: &Path, text: &str, format: &TextFormat) -> Result<(), SaveError> {
    let bytes = encode(text, format)?;
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(&bytes)?;
    temp.as_file().sync_all()?;
    if let Ok(meta) = std::fs::metadata(path) {
        std::fs::set_permissions(temp.path(), meta.permissions())?;
    }
    temp.persist(path).map_err(|e| SaveError::Io(e.error))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(bytes: &[u8]) -> Vec<u8> {
        let d = decode(bytes);
        encode(&d.text, &d.format).unwrap()
    }

    #[test]
    fn utf8_plain() {
        let d = decode("int a; // 한글\n".as_bytes());
        assert_eq!(d.format.encoding(), Encoding::Utf8);
        assert_eq!(d.format.line_ending(), LineEnding::Lf);
        assert!(!d.format.is_lossy());
        assert_eq!(d.text, "int a; // 한글\n");
    }

    #[test]
    fn utf8_bom_crlf_round_trip() {
        let bytes = b"\xEF\xBB\xBF#pragma once\r\n// \xED\x95\x9C\xEA\xB8\x80\r\n";
        let d = decode(bytes);
        assert_eq!(d.format.encoding(), Encoding::Utf8Bom);
        assert_eq!(d.format.line_ending(), LineEnding::Crlf);
        assert_eq!(d.text, "#pragma once\n// 한글\n");
        assert_eq!(round_trip(bytes), bytes);
    }

    #[test]
    fn cp949_round_trip() {
        let (cp949, _, _) = encoding_rs::EUC_KR.encode("// 오래된 아이템 코드\r\nint grade;\r\n");
        let d = decode(&cp949);
        assert_eq!(d.format.encoding(), Encoding::Cp949);
        assert!(!d.format.is_lossy());
        assert_eq!(d.text, "// 오래된 아이템 코드\nint grade;\n");
        assert_eq!(round_trip(&cp949), cp949.as_ref());
    }

    #[test]
    fn sample_game_server_cp949_file() {
        let bytes = include_bytes!("../../../samples/game-server/src/legacy/OldItem.cpp");
        let d = decode(bytes);
        assert_eq!(d.format.encoding(), Encoding::Cp949);
        assert_eq!(d.format.line_ending(), LineEnding::Crlf);
        assert!(d.text.contains("아이템 등급"));
        assert_eq!(round_trip(bytes), bytes);
    }

    #[test]
    fn utf16_le_and_be_round_trip() {
        let text = "// 리소스\r\nIDS_HELLO \"안녕\"\r\n";
        let mut le = vec![0xFF, 0xFE];
        le.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        let d = decode(&le);
        assert_eq!(d.format.encoding(), Encoding::Utf16Le);
        assert_eq!(d.format.line_ending(), LineEnding::Crlf);
        assert_eq!(d.text, text.replace("\r\n", "\n"));
        assert_eq!(round_trip(&le), le);

        let mut be = vec![0xFE, 0xFF];
        be.extend(text.encode_utf16().flat_map(u16::to_be_bytes));
        assert_eq!(decode(&be).format.encoding(), Encoding::Utf16Be);
        assert_eq!(round_trip(&be), be);
    }

    #[test]
    fn broken_bytes_are_lossy_and_not_saved() {
        let d = decode(b"int a; \xFF\xFF\n");
        assert!(d.format.is_lossy());
        assert_eq!(encode(&d.text, &d.format), Err(EncodeError::LossySource));
    }

    #[test]
    fn cp949_unmappable_char_is_reported_with_line() {
        let (cp949, _, _) = encoding_rs::EUC_KR.encode("// 한글\n");
        let d = decode(&cp949);
        let edited = "// 한글\n// 이모지 🎮\n";
        assert_eq!(
            encode(edited, &d.format),
            Err(EncodeError::Unmappable {
                line: 2, ch: '🎮'
            })
        );
    }

    #[test]
    fn mixed_line_endings_keep_untouched_lines() {
        let bytes = b"a();\r\nb();\nc();\r\n";
        let d = decode(bytes);
        assert_eq!(d.format.line_ending(), LineEnding::Mixed);
        assert_eq!(d.text, "a();\nb();\nc();\n");
        assert_eq!(round_trip(bytes), bytes);

        let edited = "a();\nb();\nnew();\nc2();\n";
        let out = encode(edited, &d.format).unwrap();
        assert_eq!(out, b"a();\r\nb();\nnew();\r\nc2();\r\n");
    }

    #[test]
    fn lone_cr_is_kept_as_text() {
        let bytes = b"a\rb\r\nc\r\n";
        let d = decode(bytes);
        assert_eq!(d.text, "a\rb\nc\n");
        assert_eq!(round_trip(bytes), bytes);
    }

    #[test]
    fn save_replaces_file_and_keeps_bytes_format() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Config.h");
        let original = b"\xEF\xBB\xBF#pragma once\r\n";
        std::fs::write(&path, original).unwrap();
        let d = load(&path).unwrap();
        save(&path, "#pragma once\n// 추가\n", &d.format).unwrap();
        let written = std::fs::read(&path).unwrap();
        assert_eq!(written, "\u{FEFF}#pragma once\r\n// 추가\r\n".as_bytes());
    }

    #[cfg(unix)]
    #[test]
    fn save_keeps_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run.sh");
        std::fs::write(&path, "echo hi\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let d = load(&path).unwrap();
        save(&path, "echo bye\n", &d.format).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o755);
    }
}
