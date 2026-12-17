use super::Routes;
use http_body_util::{BodyExt, Empty, combinators::UnsyncBoxBody};
use hyper::{
    HeaderMap, Method, Request, Response, StatusCode as Status, Version,
    body::{Bytes, Frame, Incoming},
    client, header, server,
    service::service_fn,
    upgrade,
};
use hyper_util::rt::TokioIo;
use memchr::memmem;
use std::{
    convert::Infallible,
    sync::{Arc, LazyLock},
    time::Duration,
};
use tokio::{
    io::{self, AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{OwnedSemaphorePermit, Semaphore},
    time::{sleep, timeout},
};

type Permit = Arc<OwnedSemaphorePermit>;
type Body = UnsyncBoxBody<Bytes, hyper::Error>;
const LOOP: &str = "x-chasm-proxy";

pub(super) async fn serve(listener: TcpListener, routes: Routes) {
    let capacity = Arc::new(Semaphore::new(64));
    let tunnels = Arc::new(Semaphore::new(48));
    loop {
        let permit = capacity.clone().acquire_owned().await.unwrap();
        let Ok((socket, _)) = listener.accept().await else {
            sleep(Duration::from_millis(100)).await;
            continue;
        };
        let routes = routes.clone();
        let tunnels = tunnels.clone();
        tokio::spawn(async move {
            let _ = timeout(
                Duration::from_secs(3600),
                serve_one(socket, routes, Arc::new(permit), tunnels),
            )
            .await;
        });
    }
}

// Hyper folds equal lengths and discards Content-Length alongside TE.
// Reject those before parsing, then replay every byte, including read-ahead.
async fn head(socket: &mut TcpStream) -> Option<Vec<u8>> {
    static HEAD_END: LazyLock<memmem::Finder<'static>> =
        LazyLock::new(|| memmem::Finder::new(b"\r\n\r\n"));
    let mut buf = Vec::new();
    let mut block = [0; 4096];
    while buf.len() < 32768 {
        let start = buf.len().saturating_sub(3);
        let n = socket.read(&mut block).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&block[..n]);
        if let Some(end) = HEAD_END.find(&buf[start..]) {
            if start + end + 4 > 32768 || buf.split(|&c| c == b'\r').next()?.contains(&b'#') {
                return None;
            }
            let mut framing = false;
            for line in buf[..start + end + 2].split_inclusive(|&c| c == b'\n') {
                let line = line.strip_suffix(b"\r\n")?;
                if line.is_empty() {
                    return None;
                }
                let name = line.split(|&c| c == b':').next()?;
                if name.eq_ignore_ascii_case(b"content-length")
                    || name.eq_ignore_ascii_case(b"transfer-encoding")
                {
                    if framing {
                        return None;
                    }
                    framing = true;
                }
            }
            return Some(buf);
        }
    }
    None
}

async fn serve_one(mut socket: TcpStream, routes: Routes, permit: Permit, tunnels: Arc<Semaphore>) {
    let Ok(Some(prefix)) = timeout(Duration::from_secs(10), head(&mut socket)).await else {
        let _ = socket
            .write_all(
                b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
            )
            .await;
        return;
    };
    let (read, write) = socket.into_split();
    let stream = io::join(std::io::Cursor::new(prefix).chain(read), write);
    let service = service_fn(move |request| {
        let routes = routes.clone();
        let permit = permit.clone();
        let tunnels = tunnels.clone();
        async move {
            let response = forward(request, routes, permit, tunnels)
                .await
                .unwrap_or_else(|status| {
                    let mut response =
                        Response::new(Empty::new().map_err(|never| match never {}).boxed_unsync());
                    *response.status_mut() = status;
                    response
                });
            Ok::<_, Infallible>(response)
        }
    });
    let _ = server::conn::http1::Builder::new()
        .keep_alive(false)
        .serve_connection(TokioIo::new(stream), service)
        .with_upgrades()
        .await;
}

fn single<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

fn clean(headers: &mut HeaderMap, allow_upgrade: bool) -> Result<bool, Status> {
    let mut upgrade = false;
    for value in headers.get_all(header::CONNECTION) {
        for token in value.to_str().map_err(|_| Status::BAD_REQUEST)?.split(',') {
            match token.trim().to_ascii_lowercase().as_str() {
                "keep-alive" | "close" => (),
                "upgrade" if !upgrade => upgrade = true,
                _ => return Err(Status::BAD_REQUEST),
            }
        }
    }
    if !allow_upgrade {
        headers.remove(header::UPGRADE);
        upgrade = false;
    }
    if upgrade != headers.contains_key(header::UPGRADE)
        || (upgrade
            && !single(headers, "upgrade").is_some_and(|s| s.eq_ignore_ascii_case("websocket")))
    {
        return Err(Status::BAD_REQUEST);
    }
    for name in [
        "connection",
        "keep-alive",
        "proxy-connection",
        "proxy-authorization",
        "proxy-authenticate",
        "te",
        "trailer",
    ] {
        headers.remove(name);
    }
    if upgrade {
        headers.insert(
            header::CONNECTION,
            header::HeaderValue::from_static("upgrade"),
        );
    }
    Ok(upgrade)
}

fn no_trailers(body: Incoming) -> Body {
    body.map_frame(|frame| match frame.into_data() {
        Ok(data) => Frame::data(data),
        Err(_) => Frame::trailers(HeaderMap::new()),
    })
    .boxed_unsync()
}

async fn forward(
    mut req: Request<Incoming>,
    routes: Routes,
    permit: Permit,
    tunnels: Arc<Semaphore>,
) -> Result<Response<Body>, Status> {
    let bad = Status::BAD_REQUEST;
    let gateway = Status::BAD_GATEWAY;
    let headers = req.headers();
    if req.version() != Version::HTTP_11
        || req.method() == Method::CONNECT
        || req.uri().authority().is_some()
        || req.uri().scheme().is_some()
        || !req.uri().path().starts_with('/')
        || req.uri().path().starts_with("//")
        || headers.keys().any(|name| {
            let name = name.as_str().replace('_', "-");
            matches!(
                name.as_str(),
                LOOP | "forwarded" | "x-real-ip" | "proxy-connection" | "proxy-authorization"
            ) || name.starts_with("x-forwarded-")
        })
        || (headers.contains_key(header::TRANSFER_ENCODING)
            && !single(headers, "transfer-encoding")
                .is_some_and(|s| s.eq_ignore_ascii_case("chunked")))
    {
        return Err(bad);
    }
    let host = single(headers, "host").ok_or(bad)?.to_owned();
    let websocket = clean(req.headers_mut(), true)?;
    if websocket
        && (req.method() != Method::GET
            || req.headers().contains_key(header::TRANSFER_ENCODING)
            || req.headers().contains_key(header::CONTENT_LENGTH))
    {
        return Err(bad);
    }
    let route = routes
        .read()
        .unwrap()
        .get(&host)
        .cloned()
        .ok_or(Status::NOT_FOUND)?;
    let socket = timeout(Duration::from_secs(3), TcpStream::connect(route.target))
        .await
        .map_err(|_| gateway)?
        .map_err(|_| gateway)?
        .into_std()
        .map_err(|_| gateway)?;
    let validate = route.validate.clone();
    let guard = permit.clone();
    let check = tokio::task::spawn_blocking(move || {
        let _guard = guard;
        validate(&socket).then_some(socket)
    });
    let socket = timeout(Duration::from_secs(5), check)
        .await
        .map_err(|_| gateway)?
        .map_err(|_| gateway)?
        .ok_or(gateway)?;
    if !routes
        .read()
        .unwrap()
        .get(&host)
        .is_some_and(|current| Arc::ptr_eq(&current.validate, &route.validate))
    {
        return Err(gateway);
    }
    let stream = TcpStream::from_std(socket).map_err(|_| gateway)?;
    let (mut client, connection) = client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|_| gateway)?;
    let guard = permit.clone();
    tokio::spawn(async move {
        let _guard = guard;
        let _ = timeout(Duration::from_secs(3600), connection.with_upgrades()).await;
    });
    let downstream = upgrade::on(&mut req);
    req.headers_mut()
        .insert(LOOP, header::HeaderValue::from_static("1"));
    let mut response = timeout(
        Duration::from_secs(120),
        client.send_request(req.map(no_trailers)),
    )
    .await
    .map_err(|_| Status::GATEWAY_TIMEOUT)?
    .map_err(|_| gateway)?;
    let upgraded = response.status() == Status::SWITCHING_PROTOCOLS;
    let switching = clean(response.headers_mut(), upgraded).map_err(|_| gateway)?;
    if upgraded {
        if !websocket || !switching {
            return Err(gateway);
        }
        let upstream = upgrade::on(&mut response);
        let tunnel = tunnels
            .try_acquire_owned()
            .map_err(|_| Status::SERVICE_UNAVAILABLE)?;
        tokio::spawn(async move {
            let _permit = permit;
            let _tunnel = tunnel;
            if let (Ok(a), Ok(b)) = (downstream.await, upstream.await) {
                let _ = timeout(
                    Duration::from_secs(86400),
                    io::copy_bidirectional(&mut TokioIo::new(a), &mut TokioIo::new(b)),
                )
                .await;
            }
        });
    }
    Ok(response.map(no_trailers))
}
