//! 파일 읽기·저장: 인코딩 감지와 줄바꿈 보존 (docs/stage1-contract.md 2-1, plan 3-7).

use std::io;
use std::path::Path;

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

/// 읽은 파일의 형식. 저장할 때 그대로 돌려준다.
#[derive(Debug, Clone)]
pub struct TextFormat {
    encoding: Encoding,
    line_ending: LineEnding,
    lossy: bool,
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

#[derive(Debug)]
pub enum EncodeError {
    /// 원래 인코딩으로 쓸 수 없는 글자가 있다. (줄 번호는 1부터, 글자)
    Unmappable { line: usize, ch: char },
    /// 깨진 글자가 생긴 파일은 저장하지 않는다.
    LossySource,
}

#[derive(Debug)]
pub enum SaveError {
    Encode(EncodeError),
    Io(io::Error),
}

pub fn decode(bytes: &[u8]) -> Decoded {
    let _ = bytes;
    todo!("1단계: Claude 구현 중 (stage1-engine)")
}

pub fn load(path: &Path) -> io::Result<Decoded> {
    Ok(decode(&std::fs::read(path)?))
}

pub fn encode(text: &str, format: &TextFormat) -> Result<Vec<u8>, EncodeError> {
    let _ = (text, format);
    todo!("1단계: Claude 구현 중 (stage1-engine)")
}

pub fn save(path: &Path, text: &str, format: &TextFormat) -> Result<(), SaveError> {
    let _ = (path, text, format);
    todo!("1단계: Claude 구현 중 (stage1-engine)")
}
