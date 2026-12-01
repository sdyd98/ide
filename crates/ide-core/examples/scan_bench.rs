//! 큰 폴더에서 파일 목록 만들기와 빠른 파일 열기 검색 속도를 잰다.
//!
//! 사용: cargo run --release -p ide-core --example scan_bench -- <폴더> [검색어...]
//! 실제 게임 서버 폴더로 재서 docs/plan.md 7장 성능 목표와 비교한다.

use std::time::Instant;

use ide_core::project::Project;

fn main() {
    let mut args = std::env::args().skip(1);
    let root = args.next().expect("폴더를 주세요");
    let queries: Vec<String> = args.collect();

    let t = Instant::now();
    let project = Project::open(&root).expect("프로젝트 열기 실패");
    let index = project.scan_files();
    println!("파일 {}개, 목록 만들기 {:.1}ms", index.len(), ms(t));

    let t = Instant::now();
    let top = project.list_dir(project.root()).expect("목록 실패");
    println!("맨 위 폴더 {}칸, {:.2}ms", top.len(), ms(t));

    for q in if queries.is_empty() {
        vec!["main".to_string(), "hdlr".to_string()]
    } else {
        queries
    } {
        let t = Instant::now();
        let hits = index.search(&q, 20);
        println!(
            "검색 {q:?}: {}개, {:.2}ms, 1위 {:?}",
            hits.len(),
            ms(t),
            hits.first().map(|h| h.path.display().to_string())
        );
    }
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}
