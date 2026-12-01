//! 실제로 실행 중인 herdr 서버에 연결해 본다.
//! herdr가 없으면(예: CI) 아무것도 하지 않고 통과한다.

#[test]
fn lists_agents_from_running_herdr() {
    let client = match herdr_client::Client::discover() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("건너뜀: {e}");
            return;
        }
    };
    let agents = match client.list_agents() {
        Ok(a) => a,
        Err(herdr_client::Error::Io(e)) => {
            eprintln!(
                "건너뜀: {}에서 herdr에 연결할 수 없음: {e}",
                client.endpoint()
            );
            return;
        }
        Err(e) => panic!("herdr가 응답했지만 내용이 잘못됨: {e}"),
    };
    for a in &agents {
        assert!(!a.pane_id.is_empty());
    }
    eprintln!("{}에서 에이전트 {}개", client.endpoint(), agents.len());
}

/// 실제 herdr에서 상태 감시가 첫 목록을 넘겨주는지 본다. herdr가 없으면 건너뛴다.
#[test]
fn watcher_gets_list_from_running_herdr() {
    if herdr_client::Client::discover().is_err() {
        eprintln!("건너뜀: herdr 없음");
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let _watcher = herdr_client::AgentWatcher::start(move |r| {
        let _ = tx.send(r);
    });
    match rx.recv_timeout(std::time::Duration::from_secs(5)) {
        Ok(Ok(agents)) => eprintln!("감시: 에이전트 {}개", agents.len()),
        Ok(Err(e)) => eprintln!("건너뜀: herdr에 연결할 수 없음: {e}"),
        Err(_) => panic!("5초 안에 첫 목록이 오지 않음"),
    }
}
