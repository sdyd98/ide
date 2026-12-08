use std::collections::{HashMap, HashSet};
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::symbols::{FileEntry, Symbol, SymbolKind};

const MAGIC: &[u8; 8] = b"IDESYM01";
const NO_SCOPE: u32 = u32::MAX;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileStamp {
    len: u64,
    secs: u64,
    nanos: u32,
}

impl FileStamp {
    pub(crate) fn of(meta: &Metadata) -> Option<FileStamp> {
        let modified = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
        Some(FileStamp {
            len: meta.len(),
            secs: modified.as_secs(),
            nanos: modified.subsec_nanos(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CacheKey {
    pub build: String,
    pub rules: String,
}

pub(crate) fn current_build_identity() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let stamp = FileStamp::of(&std::fs::metadata(exe).ok()?)?;
    Some(format!("{}:{}.{}", stamp.len, stamp.secs, stamp.nanos))
}

fn kind_code(kind: SymbolKind) -> u8 {
    match kind {
        SymbolKind::Namespace => 0,
        SymbolKind::Class => 1,
        SymbolKind::Struct => 2,
        SymbolKind::Union => 3,
        SymbolKind::Enum => 4,
        SymbolKind::EnumMember => 5,
        SymbolKind::Function => 6,
        SymbolKind::Method => 7,
        SymbolKind::Field => 8,
        SymbolKind::Variable => 9,
        SymbolKind::TypeAlias => 10,
        SymbolKind::Macro => 11,
        SymbolKind::Local => 12,
    }
}

fn kind_from_code(code: u8) -> Option<SymbolKind> {
    Some(match code {
        0 => SymbolKind::Namespace,
        1 => SymbolKind::Class,
        2 => SymbolKind::Struct,
        3 => SymbolKind::Union,
        4 => SymbolKind::Enum,
        5 => SymbolKind::EnumMember,
        6 => SymbolKind::Function,
        7 => SymbolKind::Method,
        8 => SymbolKind::Field,
        9 => SymbolKind::Variable,
        10 => SymbolKind::TypeAlias,
        11 => SymbolKind::Macro,
        12 => SymbolKind::Local,
        _ => return None,
    })
}

#[derive(Default)]
struct Strings<'a> {
    ids: HashMap<&'a str, u32>,
    list: Vec<&'a str>,
}

impl<'a> Strings<'a> {
    fn id(&mut self, s: &'a str) -> u32 {
        if let Some(&id) = self.ids.get(s) {
            return id;
        }
        let id = self.list.len() as u32;
        self.ids.insert(s, id);
        self.list.push(s);
        id
    }
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    put_u32(out, s.len() as u32);
    out.extend_from_slice(s.as_bytes());
}

fn cacheable<'a>(path: &'a Path, entry: &FileEntry) -> Option<(&'a str, FileStamp)> {
    let stamp = entry.stamp?;
    let rel = path.to_str()?;
    entry
        .symbols
        .iter()
        .all(|s| s.path == path)
        .then_some((rel, stamp))
}

pub(crate) fn encode(key: &CacheKey, files: &[(&Path, &FileEntry)]) -> Vec<u8> {
    let mut strings = Strings::default();
    let mut body = Vec::new();
    let kept: Vec<(&str, FileStamp, &FileEntry)> = files
        .iter()
        .filter_map(|(path, entry)| cacheable(path, entry).map(|(rel, st)| (rel, st, *entry)))
        .collect();
    put_u32(&mut body, kept.len() as u32);
    for (rel, stamp, entry) in kept {
        put_u32(&mut body, strings.id(rel));
        put_u64(&mut body, stamp.len);
        put_u64(&mut body, stamp.secs);
        put_u32(&mut body, stamp.nanos);
        put_u32(&mut body, entry.symbols.len() as u32);
        for s in &entry.symbols {
            put_u32(&mut body, strings.id(&s.name));
            let scope = s.scope.as_deref().map_or(NO_SCOPE, |sc| strings.id(sc));
            put_u32(&mut body, scope);
            body.push(kind_code(s.kind));
            put_u32(&mut body, s.line);
            put_u32(&mut body, s.col);
            put_u32(&mut body, s.end_line);
            body.push(u8::from(s.is_definition) | (u8::from(s.from_macro) << 1));
        }
        put_u32(&mut body, entry.bases.len() as u32);
        for (name, bases) in &entry.bases {
            put_u32(&mut body, strings.id(name));
            put_u32(&mut body, bases.len() as u32);
            for b in bases {
                put_u32(&mut body, strings.id(b));
            }
        }
        put_u32(&mut body, entry.var_types.len() as u32);
        for (a, b, c) in &entry.var_types {
            put_u32(&mut body, strings.id(a));
            put_u32(&mut body, strings.id(b));
            put_u32(&mut body, strings.id(c));
        }
        put_u32(&mut body, entry.words.len() as u32);
        for w in &entry.words {
            put_u32(&mut body, strings.id(w));
        }
    }
    let mut out = Vec::with_capacity(body.len() + strings.list.len() * 16 + 64);
    out.extend_from_slice(MAGIC);
    put_str(&mut out, &key.build);
    put_str(&mut out, &key.rules);
    put_u32(&mut out, strings.list.len() as u32);
    for s in &strings.list {
        put_str(&mut out, s);
    }
    out.extend_from_slice(&body);
    out
}

struct Reader<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.i.checked_add(n)?;
        let s = self.b.get(self.i..end)?;
        self.i = end;
        Some(s)
    }

    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    fn str(&mut self) -> Option<&'a str> {
        let n = self.u32()? as usize;
        std::str::from_utf8(self.take(n)?).ok()
    }

    fn count(&mut self, min_item_bytes: usize) -> Option<usize> {
        let n = self.u32()? as usize;
        (n.checked_mul(min_item_bytes)? <= self.b.len() - self.i).then_some(n)
    }
}

fn text<'a>(r: &mut Reader<'a>, table: &[&'a str]) -> Option<&'a str> {
    table.get(r.u32()? as usize).copied()
}

pub(crate) fn decode(bytes: &[u8], key: &CacheKey) -> Option<Vec<(PathBuf, FileEntry)>> {
    let mut r = Reader { b: bytes, i: 0 };
    if r.take(MAGIC.len())? != MAGIC || r.str()? != key.build || r.str()? != key.rules {
        return None;
    }
    let table_len = r.count(4)?;
    let mut table = Vec::with_capacity(table_len);
    for _ in 0..table_len {
        table.push(r.str()?);
    }
    let file_count = r.count(40)?;
    let mut files = Vec::with_capacity(file_count);
    for _ in 0..file_count {
        let path = PathBuf::from(text(&mut r, &table)?);
        let stamp = FileStamp {
            len: r.u64()?,
            secs: r.u64()?,
            nanos: r.u32()?,
        };
        let symbol_count = r.count(22)?;
        let mut symbols = Vec::with_capacity(symbol_count);
        for _ in 0..symbol_count {
            let name = text(&mut r, &table)?.to_string();
            let scope = match r.u32()? {
                NO_SCOPE => None,
                id => Some(table.get(id as usize)?.to_string()),
            };
            let kind = kind_from_code(r.u8()?)?;
            let (line, col, end_line) = (r.u32()?, r.u32()?, r.u32()?);
            let flags = r.u8()?;
            symbols.push(Symbol {
                name,
                scope,
                kind,
                path: path.clone(),
                line,
                col,
                end_line,
                is_definition: flags & 1 != 0,
                from_macro: flags & 2 != 0,
            });
        }
        let base_count = r.count(8)?;
        let mut bases = Vec::with_capacity(base_count);
        for _ in 0..base_count {
            let name = text(&mut r, &table)?.to_string();
            let n = r.count(4)?;
            let mut list = Vec::with_capacity(n);
            for _ in 0..n {
                list.push(text(&mut r, &table)?.to_string());
            }
            bases.push((name, list));
        }
        let var_count = r.count(12)?;
        let mut var_types = Vec::with_capacity(var_count);
        for _ in 0..var_count {
            var_types.push((
                text(&mut r, &table)?.to_string(),
                text(&mut r, &table)?.to_string(),
                text(&mut r, &table)?.to_string(),
            ));
        }
        let word_count = r.count(4)?;
        let mut words = HashSet::with_capacity(word_count);
        for _ in 0..word_count {
            words.insert(Box::<str>::from(text(&mut r, &table)?));
        }
        files.push((
            path,
            FileEntry {
                symbols,
                bases,
                var_types,
                words,
                stamp: Some(stamp),
            },
        ));
    }
    (r.i == bytes.len()).then_some(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> CacheKey {
        CacheKey {
            build: "b1".into(),
            rules: "r1".into(),
        }
    }

    fn entry(path: &Path) -> FileEntry {
        let sym = |name: &str, scope: Option<&str>, kind, def, mac| Symbol {
            name: name.into(),
            scope: scope.map(Into::into),
            kind,
            path: path.to_path_buf(),
            line: 3,
            col: 7,
            end_line: 9,
            is_definition: def,
            from_macro: mac,
        };
        FileEntry {
            symbols: vec![
                sym("Send", Some("Session"), SymbolKind::Method, true, false),
                sym("CS_Login", None, SymbolKind::Struct, true, true),
                sym(
                    "Local",
                    Some("Session::Send"),
                    SymbolKind::Local,
                    false,
                    false,
                ),
            ],
            bases: vec![("Session".into(), vec!["Base".into(), "Iface".into()])],
            var_types: vec![("Session".into(), "m_sock".into(), "Socket".into())],
            words: ["Send", "Session", "한글"]
                .into_iter()
                .map(Box::from)
                .collect(),
            stamp: Some(FileStamp {
                len: 120,
                secs: 1_700_000_000,
                nanos: 42,
            }),
        }
    }

    fn same(a: &FileEntry, b: &FileEntry) -> bool {
        a.symbols == b.symbols
            && a.bases == b.bases
            && a.var_types == b.var_types
            && a.words == b.words
            && a.stamp == b.stamp
    }

    #[test]
    fn round_trips_entries() {
        let p1: PathBuf = ["src", "Session.cpp"].iter().collect();
        let p2: PathBuf = ["src", "빈.h"].iter().collect();
        let e1 = entry(&p1);
        let e2 = FileEntry {
            stamp: Some(FileStamp {
                len: 0,
                secs: 1,
                nanos: 0,
            }),
            ..FileEntry::default()
        };
        let bytes = encode(&key(), &[(&p1, &e1), (&p2, &e2)]);
        let mut back = decode(&bytes, &key()).unwrap();
        back.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(back.len(), 2);
        assert_eq!(back[0].0, p1);
        assert!(same(&back[0].1, &e1));
        assert_eq!(back[1].0, p2);
        assert!(same(&back[1].1, &e2));
    }

    #[test]
    fn rejects_other_build_rules_and_damaged_bytes() {
        let p: PathBuf = "a.cpp".into();
        let e = entry(&p);
        let bytes = encode(&key(), &[(&p, &e)]);
        let other_build = CacheKey {
            build: "b2".into(),
            ..key()
        };
        let other_rules = CacheKey {
            rules: "r2".into(),
            ..key()
        };
        assert!(decode(&bytes, &other_build).is_none());
        assert!(decode(&bytes, &other_rules).is_none());
        for cut in [1, 9, bytes.len() / 2, bytes.len() - 1] {
            assert!(decode(&bytes[..cut], &key()).is_none(), "{cut}");
        }
        let mut longer = bytes.clone();
        longer.push(0);
        assert!(decode(&longer, &key()).is_none());
        let mut huge_count = bytes.clone();
        let table_at = MAGIC.len() + 4 + key().build.len() + 4 + key().rules.len();
        huge_count[table_at..table_at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode(&huge_count, &key()).is_none());
    }

    #[test]
    fn skips_entries_without_stamp() {
        let p: PathBuf = "a.cpp".into();
        let e = FileEntry {
            stamp: None,
            ..entry(&p)
        };
        let bytes = encode(&key(), &[(&p, &e)]);
        assert!(decode(&bytes, &key()).unwrap().is_empty());
    }
}
