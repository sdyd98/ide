use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::SystemTime;

use crate::compdb::{Entry, FILE_NAME, PchRole, fnv1a};

pub(crate) const DIR_NAME: &str = "pch";

#[derive(Debug)]
struct Group {
    header_name: String,
    header: PathBuf,
    members: Vec<usize>,
    emit: usize,
    out: PathBuf,
    key: String,
}

pub(crate) fn apply(clangd: Option<&Path>, cdb_dir: &Path, entries: &mut [Entry]) -> usize {
    let dir = cdb_dir.join(DIR_NAME);
    let Some(clangd) = clangd else {
        remove_unused(&dir, &HashSet::new());
        return 0;
    };
    let groups = plan(entries, &dir, &binary_key(clangd));
    let used: HashSet<PathBuf> = groups.iter().map(|g| g.out.clone()).collect();
    remove_unused(&dir, &used);
    if groups.is_empty() || std::fs::create_dir_all(&dir).is_err() {
        return 0;
    }
    let emit_entries: Vec<&Entry> = groups.iter().map(|g| &entries[g.emit]).collect();
    let Ok(json) = serde_json::to_vec_pretty(&emit_entries) else {
        return 0;
    };
    if std::fs::write(dir.join(FILE_NAME), json).is_err() {
        return 0;
    }
    let ready: Vec<bool> = std::thread::scope(|s| {
        let mut out = Vec::new();
        for chunk in groups.chunks(4) {
            let handles: Vec<_> = chunk
                .iter()
                .map(|g| {
                    let file = entries[g.emit].file.clone();
                    let dir = &dir;
                    s.spawn(move || is_fresh(g) || emit(clangd, dir, g, &file))
                })
                .collect();
            out.extend(handles.into_iter().map(|h| h.join().unwrap_or(false)));
        }
        out
    });
    let mut count = 0;
    for (g, ok) in groups.iter().zip(ready) {
        if !ok {
            continue;
        }
        count += 1;
        for &i in &g.members {
            entries[i].add_pch(&g.out, &g.header_name);
        }
    }
    count
}

pub(crate) const AUTO_MIN_FILES: usize = 3;

fn plan(entries: &[Entry], dir: &Path, binary: &str) -> Vec<Group> {
    let lower = |s: &str| s.replace('\\', "/").to_lowercase();
    let mut creators: HashMap<(String, String), Vec<usize>> = HashMap::new();
    let mut users: BTreeMap<(String, String, String), Vec<usize>> = BTreeMap::new();
    let mut auto: BTreeMap<(String, PathBuf, String, String), Vec<usize>> = BTreeMap::new();
    for (i, e) in entries.iter().enumerate() {
        match &e.pch {
            Some(PchRole::Create(h)) => creators
                .entry((lower(&e.directory), lower(h)))
                .or_default()
                .push(i),
            Some(PchRole::Use(h)) => users
                .entry((e.directory.clone(), h.clone(), e.flags_key()))
                .or_default()
                .push(i),
            None => {
                if let Some((name, header)) = auto_header(e) {
                    auto.entry((e.directory.clone(), header, name, e.flags_key()))
                        .or_default()
                        .push(i);
                }
            }
        }
    }
    let mut groups = Vec::new();
    let mut push = |header_name: String,
                    header: PathBuf,
                    flags: String,
                    mut members: Vec<usize>,
                    has_creator: bool| {
        if !has_creator {
            members.remove(0);
        }
        let Some(&emit) = members.first() else {
            return;
        };
        let key = format!(
            "{binary}\n{}\n{flags}\n{}",
            header.display(),
            entries[emit].file
        );
        let out = dir.join(format!("{:08x}.pch", fnv1a(key.as_bytes())));
        groups.push(Group {
            header_name,
            header,
            members,
            emit,
            out,
            key,
        });
    };
    for ((directory, header_name, flags), members) in users {
        let made_by = creators.get(&(lower(&directory), lower(&header_name)));
        let dirs = made_by
            .into_iter()
            .flatten()
            .chain(&members)
            .filter_map(|&i| Path::new(&entries[i].file).parent().map(Path::to_path_buf))
            .chain(std::iter::once(PathBuf::from(&directory)));
        let Some(header) = dirs
            .map(|d| crate::solution::join_entry(&d, &header_name))
            .find(|p| p.is_file())
        else {
            continue;
        };
        push(header_name, header, flags, members, made_by.is_some());
    }
    for ((_, header, header_name, flags), members) in auto {
        if members.len() >= AUTO_MIN_FILES {
            push(header_name, header, flags, members, false);
        }
    }
    groups
}

fn auto_header(e: &Entry) -> Option<(String, PathBuf)> {
    if e.has_forced_include() {
        return None;
    }
    let file = Path::new(&e.file);
    let name = first_include(file)?;
    let dir = file.parent()?.to_path_buf();
    std::iter::once(dir)
        .chain(e.include_dirs())
        .map(|d| crate::solution::join_entry(&d, &name))
        .find(|p| p.is_file())
        .map(|p| (name, p))
}

fn first_include(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut buf = vec![0u8; 8192];
    let n = std::fs::File::open(path)
        .and_then(|mut f| f.read(&mut buf))
        .ok()?;
    let text = String::from_utf8_lossy(&buf[..n]);
    let mut s = text.trim_start_matches('\u{feff}');
    loop {
        s = s.trim_start();
        if let Some(rest) = s.strip_prefix("//") {
            s = rest.split_once('\n').map(|(_, r)| r).unwrap_or("");
        } else if let Some(rest) = s.strip_prefix("/*") {
            s = rest.split_once("*/")?.1;
        } else {
            break;
        }
    }
    let rest = s
        .strip_prefix('#')?
        .trim_start_matches([' ', '\t'])
        .strip_prefix("include")?
        .trim_start_matches([' ', '\t'])
        .strip_prefix('"')?;
    let (name, _) = rest.split_once('"')?;
    (!name.is_empty() && !name.contains('\n')).then(|| name.to_string())
}

fn binary_key(clangd: &Path) -> String {
    let meta = std::fs::metadata(clangd).ok();
    let modified = meta
        .as_ref()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!(
        "{} {} {modified}",
        clangd.display(),
        meta.map(|m| m.len()).unwrap_or(0)
    )
}

fn side_file(out: &Path, ext: &str) -> PathBuf {
    let mut s = out.as_os_str().to_owned();
    s.push(ext);
    PathBuf::from(s)
}

pub(crate) fn reusable_count(cdb_dir: &Path, clangd: Option<&Path>) -> Option<usize> {
    let outs: Vec<PathBuf> = std::fs::read_dir(cdb_dir.join(DIR_NAME))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "pch"))
        .collect();
    if outs.is_empty() {
        return Some(0);
    }
    let binary = format!("{}\n", binary_key(clangd?));
    outs.iter()
        .all(|out| {
            std::fs::read_to_string(side_file(out, ".key")).is_ok_and(|k| k.starts_with(&binary))
                && deps_unchanged(out)
        })
        .then_some(outs.len())
}

fn is_fresh(g: &Group) -> bool {
    std::fs::read_to_string(side_file(&g.out, ".key"))
        .ok()
        .as_deref()
        == Some(&g.key)
        && deps_unchanged(&g.out)
}

fn deps_unchanged(out: &Path) -> bool {
    let Ok(built) = std::fs::metadata(out).and_then(|m| m.modified()) else {
        return false;
    };
    let Ok(deps) = std::fs::read_to_string(side_file(out, ".d")) else {
        return false;
    };
    let deps = parse_depfile(&deps);
    !deps.is_empty()
        && deps.iter().all(|d| {
            std::fs::metadata(d)
                .and_then(|m| m.modified())
                .is_ok_and(|t| t <= built)
        })
}

fn emit(clangd: &Path, dir: &Path, g: &Group, file: &str) -> bool {
    let _ = std::fs::remove_file(side_file(&g.out, ".key"));
    let mut cmd = Command::new(clangd);
    cmd.arg("--emit-pch")
        .arg(&g.header)
        .arg(&g.out)
        .arg(dir)
        .arg(file)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    crate::build::hide_window(&mut cmd);
    let ok = cmd.status().is_ok_and(|s| s.success()) && g.out.is_file();
    if !ok {
        let _ = std::fs::remove_file(&g.out);
        return false;
    }
    std::fs::write(side_file(&g.out, ".key"), &g.key).is_ok()
}

fn remove_unused(dir: &Path, used: &HashSet<PathBuf>) {
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    for e in read.flatten() {
        let path = e.path();
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        let Some(name) = name else { continue };
        let Some(stem) = name.split('.').next() else {
            continue;
        };
        let keep = used
            .iter()
            .any(|u| u.file_stem().is_some_and(|s| s.to_string_lossy() == stem))
            || (name == FILE_NAME && !used.is_empty());
        if !keep {
            let _ = std::fs::remove_file(&path);
        }
    }
}

fn parse_depfile(text: &str) -> Vec<String> {
    let text = text.replace("\\\r\n", " ").replace("\\\n", " ");
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if matches!(chars.peek(), Some(' ') | Some('#')) => {
                cur.push(chars.next().unwrap_or(' '));
            }
            '$' if chars.peek() == Some(&'$') => {
                chars.next();
                cur.push('$');
            }
            c if c.is_whitespace() => {
                if !cur.is_empty() {
                    tokens.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    match tokens.iter().position(|t| t.ends_with(':')) {
        Some(i) => tokens.split_off(i + 1),
        None => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(dir: &Path, file: &str, pch: Option<PchRole>) -> Entry {
        let file = dir.join(file).to_string_lossy().into_owned();
        Entry {
            directory: dir.to_string_lossy().into_owned(),
            arguments: Some(vec![
                "clang++".into(),
                "-DX".into(),
                "-c".into(),
                file.clone(),
            ]),
            file,
            command: None,
            pch,
        }
    }

    #[test]
    fn reuses_previous_pch_only_when_fresh_and_from_same_clangd() {
        let tmp = tempfile::tempdir().unwrap();
        let clangd = tmp.path().join("clangd");
        std::fs::write(&clangd, "a").unwrap();
        let other = tmp.path().join("clangd-other");
        std::fs::write(&other, "b").unwrap();
        let cdb = tmp.path().join("cdb");
        assert_eq!(reusable_count(&cdb, None), Some(0));

        let dir = cdb.join(DIR_NAME);
        std::fs::create_dir_all(&dir).unwrap();
        let header = tmp.path().join("pch.h");
        std::fs::write(&header, "#pragma once\n").unwrap();
        let out = dir.join("0000abcd.pch");
        std::fs::write(&out, "pch").unwrap();
        std::fs::write(
            side_file(&out, ".key"),
            format!("{}\n{}\n-DX\na.cpp", binary_key(&clangd), header.display()),
        )
        .unwrap();
        std::fs::write(
            side_file(&out, ".d"),
            format!("{}: {}\n", out.display(), header.display()),
        )
        .unwrap();
        let built = std::fs::metadata(&out).unwrap().modified().unwrap();
        let older = built - std::time::Duration::from_secs(60);
        std::fs::File::options()
            .write(true)
            .open(&header)
            .unwrap()
            .set_modified(older)
            .unwrap();

        assert_eq!(reusable_count(&cdb, Some(&clangd)), Some(1));
        assert_eq!(reusable_count(&cdb, Some(&other)), None);
        assert_eq!(reusable_count(&cdb, None), None);

        std::fs::File::options()
            .write(true)
            .open(&header)
            .unwrap()
            .set_modified(built + std::time::Duration::from_secs(60))
            .unwrap();
        assert_eq!(reusable_count(&cdb, Some(&clangd)), None);
    }

    #[test]
    fn parses_depfiles() {
        let d =
            "/w/x.pch: \\\n  /w/pch.h /usr/include/c++/v1/vector \\\n  /w/My\\ Dir/a.h /w/b$$.h\n";
        assert_eq!(
            parse_depfile(d),
            vec![
                "/w/pch.h",
                "/usr/include/c++/v1/vector",
                "/w/My Dir/a.h",
                "/w/b$.h"
            ]
        );
        let w =
            "C:\\w\\x.pch: C:\\w\\src\\pch.h \\\r\n  C:\\Program\\ Files\\VC\\include\\vector\r\n";
        assert_eq!(
            parse_depfile(w),
            vec![
                "C:\\w\\src\\pch.h",
                "C:\\Program Files\\VC\\include\\vector"
            ]
        );
    }

    #[test]
    fn plans_groups_by_project_and_header() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("Game");
        std::fs::create_dir_all(p.join("src")).unwrap();
        std::fs::write(p.join("src/pch.h"), "").unwrap();
        let tools = tmp.path().join("Tools");
        std::fs::create_dir_all(&tools).unwrap();
        std::fs::write(tools.join("stdafx.h"), "").unwrap();
        let entries = vec![
            entry(&p, "src/pch.cpp", Some(PchRole::Create("pch.h".into()))),
            entry(&p, "src/a.cpp", Some(PchRole::Use("pch.h".into()))),
            entry(&p, "src/b.cpp", Some(PchRole::Use("pch.h".into()))),
            entry(&p, "src/c.cpp", None),
            entry(&tools, "t1.cpp", Some(PchRole::Use("stdafx.h".into()))),
            entry(&tools, "t2.cpp", Some(PchRole::Use("stdafx.h".into()))),
            entry(&tools, "t3.cpp", Some(PchRole::Use("missing.h".into()))),
        ];
        let groups = plan(&entries, &tmp.path().join("pch"), "clangd 1");
        assert_eq!(groups.len(), 2, "{groups:?}");
        let game = groups.iter().find(|g| g.header_name == "pch.h").unwrap();
        assert_eq!(game.members, vec![1, 2]);
        assert_eq!(game.header, crate::solution::join_entry(&p, "src/pch.h"));
        let tools_group = groups.iter().find(|g| g.header_name == "stdafx.h").unwrap();
        assert_eq!(
            tools_group.members,
            vec![5],
            "만드는 파일이 없으면 하나는 PCH 없이 색인"
        );
        assert_ne!(game.out, tools_group.out);
    }

    #[test]
    fn finds_first_include_only_at_the_top() {
        let tmp = tempfile::tempdir().unwrap();
        let write = |name: &str, text: &str| {
            let p = tmp.path().join(name);
            std::fs::write(&p, text).unwrap();
            p
        };
        let cases = [
            ("a.cpp", "#include \"pch.h\"\nint a;\n", Some("pch.h")),
            (
                "b.cpp",
                "\u{feff}// 설명\n/* 여러\n줄 */\n\n  #  include \"sub/pch.h\"\n",
                Some("sub/pch.h"),
            ),
            ("c.cpp", "#define X 1\n#include \"pch.h\"\n", None),
            ("d.cpp", "#include <vector>\n", None),
            ("e.cpp", "int x;\n#include \"pch.h\"\n", None),
            ("f.cpp", "/* 닫히지 않음\n#include \"pch.h\"\n", None),
        ];
        for (name, text, want) in cases {
            let p = write(name, text);
            assert_eq!(first_include(&p).as_deref(), want, "{name}");
        }
    }

    #[test]
    fn plans_index_only_pch_for_files_sharing_first_include() {
        let tmp = tempfile::tempdir().unwrap();
        let core = tmp.path().join("ServerCore");
        let game = tmp.path().join("GameServer");
        std::fs::create_dir_all(&core).unwrap();
        std::fs::create_dir_all(&game).unwrap();
        std::fs::write(core.join("pch.h"), "#pragma once\n").unwrap();
        let mut entries = Vec::new();
        for (name, text) in [
            ("a.cpp", "#include \"pch.h\"\n"),
            ("b.cpp", "\u{feff}#include \"pch.h\"\n"),
            ("c.cpp", "// x\n#include \"pch.h\"\n"),
            ("d.cpp", "#define X\n#include \"pch.h\"\n"),
            ("e.cpp", "#include \"pch.h\"\n"),
        ] {
            std::fs::write(game.join(name), text).unwrap();
            let file = game.join(name).to_string_lossy().into_owned();
            entries.push(Entry {
                directory: game.to_string_lossy().into_owned(),
                arguments: Some(vec![
                    "clang++".into(),
                    "-I".into(),
                    "../ServerCore".into(),
                    "-c".into(),
                    file.clone(),
                ]),
                file,
                command: None,
                pch: None,
            });
        }
        let groups = plan(&entries, &tmp.path().join("pch"), "clangd 1");
        assert_eq!(groups.len(), 1, "{groups:?}");
        let g = &groups[0];
        assert_eq!(g.header_name, "pch.h");
        assert_eq!(g.header, crate::solution::join_entry(&core, "pch.h"));
        assert_eq!(
            g.members,
            vec![1, 2, 4],
            "첫 파일은 PCH 없이 색인, #define이 앞에 있는 파일은 뺌"
        );

        let mut forced = entries.clone();
        for e in &mut forced {
            e.arguments.as_mut().unwrap().insert(1, "-include".into());
            e.arguments.as_mut().unwrap().insert(2, "force.h".into());
        }
        assert!(plan(&forced, &tmp.path().join("pch"), "clangd 1").is_empty());

        let few = &entries[..2];
        assert!(plan(few, &tmp.path().join("pch"), "clangd 1").is_empty());
    }

    #[test]
    fn reads_include_dirs_from_commands() {
        let e = Entry {
            directory: "/w/Game".into(),
            file: "/w/Game/a.cpp".into(),
            command: None,
            arguments: Some(vec![
                "clang++".into(),
                "-I/abs/inc".into(),
                "-I".into(),
                "rel".into(),
                "-isystem".into(),
                "/sys".into(),
                "-c".into(),
                "/w/Game/a.cpp".into(),
            ]),
            pch: None,
        };
        assert_eq!(
            e.include_dirs(),
            vec![PathBuf::from("/abs/inc"), PathBuf::from("/w/Game/rel")]
        );
        let c = Entry {
            directory: "C:\\w\\Game".into(),
            file: "C:\\w\\Game\\a.cpp".into(),
            command: Some(
                "cl.exe /c /I\"C:\\w\\Core\" /I C:\\w\\Lib \"/imsvcC:\\VC\" \"C:\\w\\Game\\a.cpp\""
                    .into(),
            ),
            arguments: None,
            pch: None,
        };
        assert_eq!(
            c.include_dirs(),
            vec![PathBuf::from("C:\\w\\Core"), PathBuf::from("C:\\w\\Lib")]
        );
    }

    #[test]
    fn adds_and_strips_pch_flags() {
        let tmp = tempfile::tempdir().unwrap();
        let mut e = entry(tmp.path(), "a.cpp", Some(PchRole::Use("pch.h".into())));
        let before = e.arguments.clone().unwrap();
        e.add_pch(Path::new("/c/x.pch"), "pch.h");
        let after = e.arguments.clone().unwrap();
        assert_eq!(
            &after[2..8],
            [
                "-Xclang",
                "-include-pch",
                "-Xclang",
                "/c/x.pch",
                "-Xclang",
                "-pch-through-header=pch.h"
            ]
        );
        assert_eq!(after.last(), before.last());
        let mut c = Entry {
            directory: "C:\\w".into(),
            file: "C:\\w\\a.cpp".into(),
            command: Some("cl.exe /c /DX \"C:\\w\\a.cpp\"".into()),
            arguments: None,
            pch: None,
        };
        c.add_pch(Path::new("C:\\cache\\x.pch"), "pch.h");
        assert_eq!(
            c.command.as_deref().unwrap(),
            "cl.exe /c /DX -Xclang -include-pch -Xclang \"C:\\cache\\x.pch\" -Xclang \"-pch-through-header=pch.h\" \"C:\\w\\a.cpp\""
        );
    }
}
