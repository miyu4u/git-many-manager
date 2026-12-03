use crate::fixture::{Fixture, Guard, wait_for};
use serde_json::json;
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    process::Stdio,
    time::{Duration, Instant},
};

fn listen() -> TcpListener {
    let socket = TcpListener::bind("127.0.0.1:0").unwrap();
    socket.set_nonblocking(true).unwrap();
    socket
}

fn accept(socket: &TcpListener) -> TcpStream {
    let mut stream = None;
    wait_for(|| match socket.accept() {
        Ok((client, _)) => {
            // BSD의 O_NONBLOCK 상속을 해제해 read_timeout 동안 요청을 기다린다.
            client.set_nonblocking(false).unwrap();
            stream = Some(client);
            true
        }
        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => false,
        Err(err) => panic!("HTTP accept failed: {err}"),
    });
    stream.unwrap()
}

fn reject(mut stream: TcpStream) {
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut request = BufReader::new(&mut stream);
    let mut line = String::new();
    request.read_line(&mut line).unwrap();
    assert!(line.starts_with("GET /repo.git/info/refs?service=git-upload-pack "));
    loop {
        line.clear();
        assert_ne!(request.read_line(&mut line).unwrap(), 0);
        if line == "\r\n" {
            break;
        }
    }
    stream
        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
        .unwrap();
}

#[test_case::test_case(false; "헤더가 나뉘어 도착하면 전체 요청을 읽은 뒤 응답한다")]
#[test_case::test_case(true; "요청 행과 헤더가 지연되어도 전체 요청을 읽은 뒤 응답한다")]
fn delayed_request_is_read_completely(delay_request_line: bool) {
    let socket = listen();
    let address = socket.local_addr().unwrap();
    let writer = std::thread::spawn(move || {
        let mut client = TcpStream::connect(address).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        if delay_request_line {
            std::thread::sleep(Duration::from_millis(150));
        }
        client
            .write_all(b"GET /repo.git/info/refs?service=git-upload-pack HTTP/1.1\r\n")
            .unwrap();
        std::thread::sleep(Duration::from_millis(150));
        client.write_all(b"Host: local").unwrap();
        std::thread::sleep(Duration::from_millis(150));
        client.write_all(b"host\r\n\r\n").unwrap();
        let mut response = String::new();
        BufReader::new(client).read_line(&mut response).unwrap();
        assert_eq!(response, "HTTP/1.1 404 Not Found\r\n");
    });
    reject(accept(&socket));
    writer.join().unwrap();
}

#[test]
fn fetch_capacity_is_shared_by_independent_cli_processes_on_different_ports() {
    for (interval_ms, slots) in [(1_400, 2), (0, 1)] {
        let f = Fixture::new();
        let g = Fixture::new();
        f.init_repo();
        g.init_repo();
        fs::create_dir_all(&f.state).unwrap();
        fs::write(
            f.state.join("config.json"),
            json!({
                "fetch": { "min_interval_ms": interval_ms, "max_concurrent": slots }
            })
            .to_string(),
        )
        .unwrap();
        let a = listen();
        let b = listen();
        for (fixture, socket) in [(&f, &a), (&g, &b)] {
            let repo = fixture.repo.to_str().unwrap();
            let url = format!("http://{}/repo.git", socket.local_addr().unwrap());
            fixture.git(&fixture.repo, &["remote", "set-url", "origin", &url]);
            f.ok(&["add", repo, "--interval", "10"]);
        }
        let spawn_sync = |fixture: &Fixture| {
            Guard(
                f.explicit()
                    .arg("sync")
                    .arg(&fixture.repo)
                    .env("NO_PROXY", "127.0.0.1")
                    .env("no_proxy", "127.0.0.1")
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap(),
            )
        };
        let mut first = spawn_sync(&f);
        let first_request = accept(&a);
        let first_started = Instant::now();
        let mut second = spawn_sync(&g);
        if slots == 1 {
            wait_for(|| {
                fs::read_to_string(f.state.join("operations.jsonl"))
                    .is_ok_and(|logs| logs.contains("repo-2: sync started"))
            });
            std::thread::sleep(Duration::from_millis(500));
            assert!(matches!(b.accept(), Err(err) if err.kind() == std::io::ErrorKind::WouldBlock));
            reject(first_request);
            reject(accept(&b));
        } else {
            let second_request = accept(&b);
            assert!(first_started.elapsed() >= Duration::from_millis(1_200));
            // The second slot can start while the first request is still open.
            reject(first_request);
            reject(second_request);
        }
        assert_eq!(first.0.wait().unwrap().code(), Some(1));
        assert_eq!(second.0.wait().unwrap().code(), Some(1));
    }
}
