use chasm_url_router::{Route, Router};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    thread,
    time::Duration,
};

fn backend() -> TcpListener {
    TcpListener::bind("127.0.0.1:0").unwrap()
}

fn client(port: u16) -> TcpStream {
    let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream
}

fn read_head(stream: &mut BufReader<TcpStream>) -> String {
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") {
        assert_ne!(stream.read_line(&mut head).unwrap(), 0, "{head}");
    }
    head
}

fn request(port: u16, text: &str) -> String {
    let mut stream = client(port);
    stream.write_all(text.as_bytes()).unwrap();
    let mut result = String::new();
    stream.read_to_string(&mut result).unwrap();
    result
}

fn route(listener: &TcpListener) -> Route {
    Route::new(
        "durable",
        "Feature / UI",
        "My.Project",
        listener.local_addr().unwrap(),
        |_| true,
    )
}

fn publish(router: &Router, route: Route) -> String {
    router.replace(vec![route]).unwrap()[0][7..].to_owned()
}

#[test]
fn origins_are_bounded_stable_and_isolated() {
    let server = backend();
    let route = route(&server);
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("claims.sqlite");
    let router = Router::start("a", &db).unwrap();
    let url = router.replace(vec![route.clone()]).unwrap().remove(0);
    assert_eq!(
        url,
        format!("http://feature-ui.my-project.localhost:{}", router.port())
    );
    let other = Router::start("b", &db).unwrap();
    assert_ne!(router.port(), other.port());
    assert!(
        other.replace(vec![route.clone()]).unwrap()[0]
            .starts_with("http://feature-ui-2.my-project.localhost:")
    );
    let target = server.local_addr().unwrap();
    let collision = Route::new("other", "feature-ui", "my-project", target, |_| true);
    assert_ne!(url, router.replace(vec![collision]).unwrap()[0]);
    let long = Route::new("id", "🌿", &"X-".repeat(200), target, |_| true);
    let long = router.replace(vec![long]).unwrap().remove(0);
    assert!(long.starts_with("http://local."));
    assert!(
        long.split('.')
            .all(|label| label.len() <= 63 && !label.ends_with('-'))
    );
    let invalid = |addr| Route::new("id", "w", "p", addr, |_| true);
    for addr in [
        ("127.0.0.1", router.port()),
        ("127.0.0.1", 0),
        ("192.0.2.1", 80),
    ] {
        assert!(
            router
                .replace(vec![invalid(
                    format!("{}:{}", addr.0, addr.1).parse().unwrap()
                )])
                .is_err()
        );
    }
    assert!(router.replace(vec![route.clone(), route.clone()]).is_err());
    drop(router);
    assert_eq!(
        url,
        Router::start("a", &db)
            .unwrap()
            .replace(vec![route])
            .unwrap()[0]
    );
}

#[test]
fn service_names_keep_the_original_destination_across_restarts() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("claims.sqlite");
    let web = backend();
    let api = backend();
    let web_route = route(&web).with_service("web");
    let api_route = route(&api).with_service("api");
    let router = Router::start("services", &db).unwrap();
    let host = publish(&router, web_route.clone());
    let urls = router
        .replace(vec![web_route.clone(), api_route.clone()])
        .unwrap();
    assert_eq!(
        urls,
        [format!("http://web.{host}"), format!("http://api.{host}")]
    );
    // Both names for the original service must stay bound to the web socket.
    for name in [host.clone(), format!("web.{host}")] {
        let mut browser = client(router.port());
        write!(browser, "GET / HTTP/1.1\r\nHost: {name}\r\n\r\n").unwrap();
        let mut app = BufReader::new(web.accept().unwrap().0);
        assert!(read_head(&mut app).contains(&name));
    }
    router.replace(vec![api_route.clone()]).unwrap();
    assert!(
        request(
            router.port(),
            &format!("GET / HTTP/1.1\r\nHost: {host}\r\n\r\n")
        )
        .starts_with("HTTP/1.1 404")
    );
    drop(router);
    let restarted = Router::start("services", &db).unwrap();
    assert_eq!(
        restarted.replace(vec![api_route, web_route]).unwrap(),
        [urls[1].clone(), urls[0].clone()]
    );
}

#[test]
fn rejects_before_connect() {
    let server = backend();
    let router = Router::start("reject", std::path::Path::new(":memory:")).unwrap();
    let host = publish(&router, route(&server));
    for header in [
        "Host: unrelated",
        "Forwarded: host=evil",
        "X-Forwarded-Host: evil",
        "X-Chasm-Proxy: 1",
        "Connection: Host",
        "Content-Length: 1\r\nTransfer-Encoding: chunked",
        "Content-Length: 0\r\nContent-Length: 0",
        "X_Forwarded-Host: evil",
    ] {
        let response = request(
            router.port(),
            &format!("GET / HTTP/1.1\r\nHost: {host}\r\n{header}\r\n\r\n"),
        );
        assert!(response.starts_with("HTTP/1.1 400"), "{header}: {response}");
    }
    for line in [
        "CONNECT example.com:443",
        "GET http://example.com/",
        "GET //example.com/",
        "GET /admin#ignored",
    ] {
        assert!(
            request(
                router.port(),
                &format!("{line} HTTP/1.1\r\nHost: {host}\r\n\r\n")
            )
            .starts_with("HTTP/1.1 400")
        );
    }
    for wrong in [
        "localhost",
        host.split(':').next().unwrap(),
        "unknown.chasm.localhost:1024",
    ] {
        assert!(
            request(
                router.port(),
                &format!("GET / HTTP/1.1\r\nHost: {wrong}\r\n\r\n")
            )
            .starts_with("HTTP/1.1 404")
        );
    }
    server.set_nonblocking(true).unwrap();
    assert_eq!(
        server.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn streams_and_routes_concurrently() {
    let router = Router::start("stream", std::path::Path::new(":memory:")).unwrap();
    let servers = [backend(), backend()];
    let urls = router.replace(servers.iter().map(route).collect()).unwrap();
    let mut clients = Vec::new();
    for url in urls {
        let host = url[7..].to_string();
        let mut browser = client(router.port());
        write!(browser,"POST /a%20b?q=1 HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nContent-Length: 6\r\n\r\nabc").unwrap();
        clients.push((browser, host));
    }
    for (i, (mut browser, host)) in clients.into_iter().enumerate().rev() {
        let mut app = BufReader::new(servers[i].accept().unwrap().0);
        let head = read_head(&mut app).to_ascii_lowercase();
        assert!(head.starts_with("post /a%20b?q=1 http/1.1"));
        assert!(head.contains(&format!("host: {host}\r\n")));
        assert!(head.contains(&format!("origin: http://{host}\r\n")));
        let mut bytes = [0; 3];
        app.read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, b"abc");
        browser.write_all(b"def").unwrap();
        app.read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, b"def");
        write!(
            app.get_mut(),
            "HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\n{i}"
        )
        .unwrap();
        let mut response = String::new();
        browser.read_to_string(&mut response).unwrap();
        assert!(response.ends_with(&i.to_string()), "{response}");
    }
}

#[test]
fn withdrawal_or_failed_ownership_sends_no_bytes() {
    for authorized in [true, false] {
        let router = Router::start("withdraw", std::path::Path::new(":memory:")).unwrap();
        let server = backend();
        let (ready, wait) = mpsc::channel();
        let (resume, paused) = mpsc::channel();
        let paused = std::sync::Mutex::new(paused);
        let host = publish(
            &router,
            Route::new(
                "id",
                "w",
                "p",
                server.local_addr().unwrap(),
                move |socket| {
                    ready.send(socket.local_addr().unwrap()).unwrap();
                    paused.lock().unwrap().recv().unwrap();
                    authorized
                },
            ),
        );
        let port = router.port();
        let browser = thread::spawn(move || {
            request(port, &format!("GET / HTTP/1.1\r\nHost: {host}\r\n\r\n"))
        });
        let (mut app, addr) = server.accept().unwrap();
        assert_eq!(wait.recv().unwrap(), addr);
        if authorized {
            router.replace(vec![]).unwrap();
        }
        resume.send(()).unwrap();
        assert_eq!(app.read(&mut [0]).unwrap(), 0);
        assert!(browser.join().unwrap().starts_with("HTTP/1.1 502"));
    }
}

#[test]
fn websocket_preserves_read_ahead_and_stops_on_drop() {
    let router = Router::start("hmr", std::path::Path::new(":memory:")).unwrap();
    let server = backend();
    let host = publish(&router, route(&server));
    let mut browser = BufReader::new(client(router.port()));
    write!(browser.get_mut(),"GET /hmr HTTP/1.1\r\nHost: {host}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Protocol: vite-hmr\r\n\r\nearly").unwrap();
    let mut app = BufReader::new(server.accept().unwrap().0);
    assert!(read_head(&mut app).contains("vite-hmr"));
    write!(
        app.get_mut(),
        "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\nhello"
    )
    .unwrap();
    assert!(read_head(&mut browser).starts_with("HTTP/1.1 101"));
    let mut bytes = [0; 5];
    browser.read_exact(&mut bytes).unwrap();
    assert_eq!(&bytes, b"hello");
    app.read_exact(&mut bytes).unwrap();
    assert_eq!(&bytes, b"early");
    app.get_mut().write_all(&bytes).unwrap();
    browser.read_exact(&mut bytes).unwrap();
    assert_eq!(&bytes, b"early");
    drop(router);
    assert_eq!(browser.read(&mut bytes).unwrap(), 0);
}

#[test]
fn chunked_body_ends_before_pipelined_request() {
    let router = Router::start("chunked", std::path::Path::new(":memory:")).unwrap();
    let server = backend();
    let host = publish(&router, route(&server));
    let mut browser = client(router.port());
    write!(browser, "POST /%23 HTTP/1.1\r\nHost: {host}\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\nGET /next HTTP/1.1\r\nHost: {host}\r\n\r\n").unwrap();
    let mut app = BufReader::new(server.accept().unwrap().0);
    assert!(read_head(&mut app).starts_with("POST /%23 "));
    let mut chunk = [0; 13];
    app.read_exact(&mut chunk).unwrap();
    assert_eq!(&chunk, b"3\r\nabc\r\n0\r\n\r\n");
    write!(app.get_mut(), "HTTP/1.1 204 No Content\r\n\r\n").unwrap();
    let mut response = String::new();
    browser.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 204"));
    assert_eq!(app.read(&mut chunk).unwrap(), 0);
    server.set_nonblocking(true).unwrap();
    assert!(server.accept().is_err());
}
