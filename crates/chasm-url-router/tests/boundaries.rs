use chasm_url_router::{Route, Router};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    time::Duration,
};

fn service(server: &TcpListener) -> Route {
    Route::new("id", "w", "p", server.local_addr().unwrap(), |_| true)
}

fn refused(line: &str) {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let router = Router::start(line, std::path::Path::new(":memory:")).unwrap();
    let route = service(&server);
    let url = router.replace(vec![route]).unwrap().remove(0);
    let mut browser = TcpStream::connect(("127.0.0.1", router.port())).unwrap();
    browser
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    write!(browser, "{line}\r\nHost: {}\r\n\r\n", &url[7..]).unwrap();
    let mut response = String::new();
    let result = browser.read_to_string(&mut response);
    server.set_nonblocking(true).unwrap();
    assert!(server.accept().is_err(), "reached backend");
    result.unwrap();
    assert!(response.starts_with("HTTP/1.1 400"));
}

#[test]
fn rejects_fragment() {
    refused("GET /admin#ignored HTTP/1.1");
}

#[test]
fn rejects_forwarding_alias() {
    refused("GET / HTTP/1.1\r\nX_Forwarded-Host: evil");
}

#[test]
fn both_families() {
    let Ok(server) = TcpListener::bind("[::1]:0") else {
        return;
    };
    let router = Router::start("families", std::path::Path::new(":memory:")).unwrap();
    let mut browser = TcpStream::connect(("::1", router.port())).unwrap();
    let route = service(&server);
    let url = router.replace(vec![route]).unwrap().remove(0);
    write!(browser, "GET / HTTP/1.1\r\nHost: {}\r\n\r\n", &url[7..]).unwrap();
    let mut app = server.accept().unwrap().0;
    assert!(app.read(&mut [0; 1024]).unwrap() > 0);
    write!(app, "HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n").unwrap();
    let mut response = String::new();
    browser.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 200"));
}

#[test]
fn ordinary_upgrade_advertisement() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let router = Router::start("advertise", std::path::Path::new(":memory:")).unwrap();
    let mut browser = TcpStream::connect(("127.0.0.1", router.port())).unwrap();
    let route = service(&server);
    let url = router.replace(vec![route]).unwrap().remove(0);
    write!(browser, "GET / HTTP/1.1\r\nHost: {}\r\n\r\n", &url[7..]).unwrap();
    let mut app = server.accept().unwrap().0;
    assert!(app.read(&mut [0; 1024]).unwrap() > 0);
    write!(
        app,
        "HTTP/1.1 200 OK\r\nConnection: Upgrade\r\nUpgrade: h2c\r\nContent-Length: 0\r\n\r\n"
    )
    .unwrap();
    let mut response = String::new();
    browser.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
}

#[test]
fn ipv6_service_has_distinct_origin() {
    let router = Router::start("dual", std::path::Path::new(":memory:")).unwrap();
    let route = |s: &str| Route::new("id", "w", "p", s.parse().unwrap(), |_| true);
    let a = route("127.0.0.1:3000");
    let b = route("[::1]:3000");
    let urls = router.replace(vec![a, b]).unwrap();
    assert_ne!(urls[0], urls[1]);
}

#[test]
fn saturation() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let router = Router::start("saturated", std::path::Path::new(":memory:")).unwrap();
    let route = service(&server);
    let url = router.replace(vec![route]).unwrap().remove(0);
    let mut peers = vec![];
    for _ in 0..128 {
        let mut browser = TcpStream::connect(("127.0.0.1", router.port())).unwrap();
        write!(
            browser,
            "GET / HTTP/1.1\r\nHost: {}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n",
            &url[7..]
        )
        .unwrap();
        let mut app = server.accept().unwrap().0;
        app.read_exact(&mut [0]).unwrap();
        write!(
            app,
            "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n"
        )
        .unwrap();
        let mut status = [0; 12];
        browser.read_exact(&mut status).unwrap();
        if status.ends_with(b"503") {
            break;
        }
        peers.push((browser, app));
    }
    let mut browser = TcpStream::connect(("127.0.0.1", router.port())).unwrap();
    browser
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    write!(browser, "GET / HTTP/1.1\r\nHost: unknown\r\n\r\n").unwrap();
    browser.read_exact(&mut [0]).unwrap();
}
