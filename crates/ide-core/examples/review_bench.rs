//! 큰 프로젝트에서 검토 기준점·바뀐 파일 목록 속도를 잰다.
//!
//! 사용: cargo run --release -p ide-core --example review_bench -- <폴더>
//! 주의: 그 폴더 안에 `.ide/`(그림자 저장소)가 생긴다. 복사본에서 재는 것을 권한다.

use std::time::Instant;

use ide_core::project::Project;
use ide_core::review::{DiffOptions, ReviewRepo};

fn main() {
    let root = std::env::args().nth(1).expect("폴더를 주세요");
    let project = Project::open(&root).expect("프로젝트 열기 실패");

    let t = Instant::now();
    let repo = ReviewRepo::open(&project).expect("그림자 저장소 실패");
    println!("처음 열기(기준점 찍기 포함): {:.0}ms", ms(t));

    let t = Instant::now();
    let set = repo.changes().expect("변경 목록 실패");
    println!(
        "바뀐 것 없을 때 목록: {:.0}ms, {}개",
        ms(t),
        set.files.len()
    );

    // 파일 하나를 고쳐 본다.
    let target = project
        .scan_files()
        .paths()
        .iter()
        .find(|p| p.extension().is_some_and(|e| e == "rs" || e == "cpp"))
        .cloned()
        .expect("고칠 파일이 없음");
    let path = project.root().join(&target);
    let mut text = std::fs::read_to_string(&path).unwrap_or_default();
    text.push_str("\n// review_bench\n");
    std::fs::write(&path, text).unwrap();

    let t = Instant::now();
    let set = repo.changes().expect("변경 목록 실패");
    println!(
        "파일 1개 고친 뒤 목록: {:.0}ms, {}개",
        ms(t),
        set.files.len()
    );

    let t = Instant::now();
    let patch = repo
        .file_patch(&set, &target, DiffOptions::default())
        .expect("패치 실패");
    println!(
        "패치 하나: {:.1}ms, {}줄",
        ms(t),
        patch.patch.lines().count()
    );

    let t = Instant::now();
    repo.mark_reviewed().expect("검토 완료 실패");
    println!("검토 완료: {:.0}ms", ms(t));
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}
