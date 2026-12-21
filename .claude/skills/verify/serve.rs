//! The real app's site over HTTP on loopback, for a browser to drive: the window's stand-in.
//! Never part of the crate: `verify.sh build` copies it into a copy of the checkout as
//! `src/verify_serve.rs`, with `examples/verify_serve.rs` calling [`serve`].
//!
//! - `/<token>/<path>` is the site's answer for `postil://localhost/<path>`; anything else is
//!   404, so only who knows the token reaches it.
//! - `/<token>/events` streams a server-sent event per nudge: `run` or `hub`, which the
//!   driver's init script turns into `window.postil.runChanged()` or `hubChanged()`, as the
//!   window does.
//! - `/<token>/shutdown` stops the site, and its agents, and exits.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex};

use wry::http::Request;

use crate::run::{Notify, Signals};
use crate::site::{Reply, start_site};

/// The open event streams of the page.
type Listeners = Arc<Mutex<Vec<TcpStream>>>;

/// Serves the site, with the project in `dir` open, on `127.0.0.1:port` until shut down.
pub fn serve(dir: Option<&Path>, port: u16, token: &str) {
    let listeners: Listeners = Arc::default();
    let nudge = |event: &'static [u8]| -> Notify {
        let listeners = Arc::clone(&listeners);
        Arc::new(move || {
            if let Ok(mut open) = listeners.lock() {
                open.retain_mut(|stream| stream.write_all(event).is_ok());
            }
        })
    };
    let signals = Signals {
        run: nudge(b"data: run\n\n"),
        hub: nudge(b"data: hub\n\n"),
    };

    let (site, _) = start_site(dir, None, signals).expect("the site starts");
    let site = Arc::new(site);
    site.start_background_services();

    let listener = TcpListener::bind(("127.0.0.1", port)).expect("the port is free");
    let prefix = format!("/{token}/");
    for stream in listener.incoming().flatten() {
        let site = Arc::clone(&site);
        let listeners = Arc::clone(&listeners);
        let prefix = prefix.clone();
        std::thread::spawn(move || {
            let mut stream = stream;
            let Some(mut request) = read(&stream) else {
                return;
            };

            let target = request.uri().to_string();
            let Some(rest) = target.strip_prefix(&prefix).map(str::to_owned) else {
                drop(stream.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\n\r\n"));
                return;
            };

            if rest == "events" {
                let head = b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n";
                if stream.write_all(head).is_ok()
                    && let Ok(mut open) = listeners.lock()
                {
                    open.push(stream);
                }
                return;
            }

            if rest == "shutdown" {
                site.shutdown();
                std::process::exit(0);
            }

            let Ok(uri) = format!("postil://localhost/{rest}").parse() else {
                drop(stream.write_all(b"HTTP/1.1 400 Bad Request\r\ncontent-length: 0\r\n\r\n"));
                return;
            };
            *request.uri_mut() = uri;
            write(&mut stream, &site.respond(&request));
        });
    }
}

/// The request on `stream`, or `None` when it closed before a whole one came.
fn read(stream: &TcpStream) -> Option<Request<Vec<u8>>> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;

    let mut parts = line.split_whitespace();
    let mut request = Request::builder().method(parts.next()?).uri(parts.next()?);
    let mut length = 0;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).ok()? == 0 {
            return None;
        }

        let header = header.trim_end();
        if header.is_empty() {
            break;
        }

        let (name, value) = header.split_once(':')?;
        if name.eq_ignore_ascii_case("content-length") {
            length = value.trim().parse().ok()?;
        }
        request = request.header(name, value.trim());
    }

    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;

    request.body(body).ok()
}

/// Writes `reply` on `stream` and closes it.
fn write(stream: &mut TcpStream, reply: &Reply) {
    let mut head = format!("HTTP/1.1 {}\r\n", reply.status());
    for (name, value) in reply.headers() {
        if let Ok(value) = value.to_str() {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
    }

    head.push_str(&format!(
        "content-length: {}\r\nconnection: close\r\n\r\n",
        reply.body().len()
    ));
    drop(stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(reply.body())));
}
