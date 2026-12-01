//! 파일 읽기·저장: 인코딩 감지와 줄바꿈 보존 (docs/stage1-contract.md 2-1, plan 3-7).
//!
//! - 인코딩 감지 순서: BOM(UTF-8 / UTF-16 LE / UTF-16 BE) → UTF-8 → CP949.
//! - 변환 중 깨진 글자가 생기면 `is_lossy()`. 그런 파일은 저장하지 않는다 (원본 바이트 보호).
//! - 줄바꿈은 읽을 때 LF로 바꾸고, 저장할 때 되돌린다. CRLF·LF가 섞인 파일은 고치지 않은 줄의
//!   원래 줄바꿈을 지킨다 (그래야 git diff에 손대지 않은 줄이 섞이지 않는다).

use std::borrow::Cow;
use std::fmt;
use std::io::{self, Write};
use std::path::Path;
use std::sync::Arc;

/// 파일 인코딩.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    Cp949,
}

impl Encoding {
    /// 상태바에 보여 줄 이름.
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

/// 파일 줄바꿈.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEnding {
    Lf,
    Crlf,
    /// CRLF와 LF가 섞여 있다. 저장할 때 고치지 않은 줄은 원래 줄바꿈을 지킨다.
    Mixed,
}

impl LineEnding {
    /// 상태바에 보여 줄 이름.
    pub fn label(self) -> &'static str {
        match self {
            LineEnding::Lf => "LF",
            LineEnding::Crlf => "CRLF",
            LineEnding::Mixed => "혼합",
        }
    }
}

/// 혼합 줄바꿈 파일의 원래 상태: LF로 바꾼 원래 줄들과, 줄마다 CRLF였는지.
#[derive(Debug)]
struct MixedLines {
    lines: Vec<String>,
    crlf: Vec<bool>,
    /// 새로 생긴 줄에 쓸 줄바꿈 (더 많이 쓰인 쪽).
    crlf_for_new: bool,
}

/// 읽은 파일의 형식. 저장할 때 그대로 돌려준다.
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

    /// 변환 중 깨진 글자가 생긴 파일. 화면은 읽기 전용으로 연다.
    pub fn is_lossy(&self) -> bool {
        self.lossy
    }
}

/// 읽은 결과.
#[derive(Debug, Clone)]
pub struct Decoded {
    /// 줄바꿈은 항상 LF.
    pub text: String,
    pub format: TextFormat,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EncodeError {
    /// 원래 인코딩으로 쓸 수 없는 글자가 있다. 줄 번호는 1부터.
    Unmappable { line: usize, ch: char },
    /// 깨진 글자가 생긴 파일은 저장하지 않는다.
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

/// 바이트를 글자로 바꾼다.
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
    // WHATWG의 EUC-KR은 Windows CP949(UHC)를 포함한다.
    let (text, had_errors) = encoding_rs::EUC_KR.decode_without_bom_handling(bytes);
    (text.into_owned(), Encoding::Cp949, had_errors)
}

/// CRLF를 LF로 바꾸고, 원래 줄바꿈 상태를 알아낸다. 홀로 있는 CR은 글자로 둔다.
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
    // 혼합: 줄마다 원래 줄바꿈을 기억한다.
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
    // 마지막 조각은 줄바꿈 뒤의 나머지라서 줄바꿈 정보가 없다.
    crlf.pop();
    if let Some(last) = lines.last_mut() {
        // split 결과의 마지막 조각에 붙은 \r은 줄바꿈이 아니라 글자였으므로 되돌린다.
        if raw.ends_with('\r') {
            last.push('\r');
        }
    }
    let mixed = MixedLines {
        lines,
        crlf,
        crlf_for_new: crlf_count >= lf_count,
    };
    (text, LineEnding::Mixed, Some(Arc::new(mixed)))
}

/// 파일을 읽는다.
pub fn load(path: &Path) -> io::Result<Decoded> {
    Ok(decode(&std::fs::read(path)?))
}

/// 원래 인코딩과 줄바꿈으로 되돌려 바이트로 만든다.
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

/// CP949로 쓸 수 없는 첫 글자와 그 줄 번호.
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
    // encode가 실패했다고 했으니 여기 오지 않는다.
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

/// 혼합 줄바꿈 복원: 원래 줄과 같은 줄은 원래 줄바꿈, 새로 생긴 줄은 더 많이 쓰인 줄바꿈.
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

/// 임시 파일에 쓰고 바꿔치기한다. 원래 파일 권한은 그대로 둔다.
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
        // 0xFF 0xFF는 UTF-8도 CP949도 아니다.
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
        // 1, 3번째 줄은 CRLF, 2번째 줄은 LF. CRLF가 더 많다.
        let bytes = b"a();\r\nb();\nc();\r\n";
        let d = decode(bytes);
        assert_eq!(d.format.line_ending(), LineEnding::Mixed);
        assert_eq!(d.text, "a();\nb();\nc();\n");
        // 그대로 저장하면 바이트도 그대로.
        assert_eq!(round_trip(bytes), bytes);

        // b() 아래에 새 줄을 넣고 c()를 고친다.
        let edited = "a();\nb();\nnew();\nc2();\n";
        let out = encode(edited, &d.format).unwrap();
        // a, b는 원래 줄바꿈 그대로, 새 줄과 고친 줄은 더 많이 쓰인 CRLF.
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
