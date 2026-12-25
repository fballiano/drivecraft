//! MEGA refuses requests at times. When it refuses all tries, its library in
//! rclone loses the error (go-mega issue #67): a delete reports success, and
//! the file stays online. An upload of a new version deletes the old one the
//! same way, so then two files have one name.
//!
//! A proxy before the WebDAV server of the tests does the same.

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write, copy};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use crate::support::{Drive, Online};

#[derive(Default)]
struct State {
    refuses: bool,
    /// The number of refused deletes.
    refused: usize,
    /// The old versions that an upload did not delete. The rclone that made
    /// the upload does not see them.
    kept: HashMap<String, Kept>,
    /// The newer version behind a file: a delete of the path deletes only the
    /// file that rclone finds first.
    behind: HashMap<String, Vec<u8>>,
}

struct Kept {
    text: Vec<u8>,
    time: SystemTime,
    /// The number of listings after the upload. The first one comes from the
    /// rclone that made it (`Engine::remember_deleted`), the next one from a
    /// new rclone, or from the next bisync.
    listings: usize,
}

struct Proxy {
    state: Arc<Mutex<State>>,
}

/// What each request needs.
#[derive(Clone)]
struct Place {
    state: Arc<Mutex<State>>,
    server: String,
    online: PathBuf,
}

impl Place {
    /// A new rclone finds the old versions first.
    fn show_kept(&self, state: &mut State) {
        for kept in state.kept.values_mut() {
            kept.listings += 1;
        }
        let old = state.kept.extract_if(|_, kept| kept.listings > 1);
        for (path, kept) in old.collect::<Vec<_>>() {
            let file = self.online.join(&path);
            state.behind.insert(path, fs::read(&file).unwrap());
            fs::write(&file, kept.text).unwrap();
            let file = fs::File::options().write(true).open(file).unwrap();
            file.set_modified(kept.time).unwrap();
        }
    }
}

impl Proxy {
    /// Starts the proxy for the server at `port`. `online` is its folder.
    fn start(port: &str, online: PathBuf) -> (Proxy, u16) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let own = listener.local_addr().unwrap().port();
        let place = Place {
            state: Default::default(),
            server: format!("127.0.0.1:{port}"),
            online,
        };
        let state = place.state.clone();
        std::thread::spawn(move || {
            for client in listener.incoming().flatten() {
                let place = place.clone();
                std::thread::spawn(move || answer(client, &place));
            }
        });
        (Proxy { state }, own)
    }

    fn refuse(&self, refuses: bool) {
        self.state.lock().unwrap().refuses = refuses;
    }

    fn refused(&self) -> usize {
        self.state.lock().unwrap().refused
    }
}

/// One request for each connection.
fn answer(mut client: TcpStream, place: &Place) -> Option<()> {
    let mut head = Vec::new();
    let mut byte = [0];
    while !head.ends_with(b"\r\n\r\n") {
        client.read_exact(&mut byte).ok()?;
        head.push(byte[0]);
    }
    let head = String::from_utf8(head).ok()?;
    let mut words = head.split(' ');
    let (method, path) = (words.next()?, words.next()?.trim_matches('/').to_string());
    let done = {
        let mut state = place.state.lock().unwrap();
        if method == "PROPFIND" && path.is_empty() {
            place.show_kept(&mut state);
        }
        let file = place.online.join(&path);
        match method {
            "DELETE" if state.refuses => {
                state.refused += 1;
                true
            }
            "DELETE" => match state.behind.remove(&path) {
                Some(text) => fs::write(file, text).is_ok(),
                None => false,
            },
            "PUT" if state.refuses && file.is_file() => {
                let kept = Kept {
                    text: fs::read(&file).unwrap(),
                    time: file.metadata().unwrap().modified().unwrap(),
                    listings: 0,
                };
                state.kept.insert(path, kept);
                state.refused += 1;
                false
            }
            _ => false,
        }
    };
    if done {
        let none = "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n";
        return client.write_all(none.as_bytes()).ok();
    }
    let mut upstream = TcpStream::connect(&place.server).ok()?;
    let head = head.replacen("\r\n", "\r\nConnection: close\r\n", 1);
    upstream.write_all(head.as_bytes()).ok()?;
    let (mut from, mut to) = (client.try_clone().ok()?, upstream.try_clone().ok()?);
    std::thread::spawn(move || copy(&mut from, &mut to));
    let _ = copy(&mut upstream, &mut client);
    client.shutdown(Shutdown::Both).ok()
}

fn mega() -> (Drive, Proxy) {
    let mut proxy = None;
    let d = Drive::new_through(Online::Mega, |port, online| {
        let (started, port) = Proxy::start(port, online);
        proxy = Some(started);
        port
    });
    (d, proxy.unwrap())
}

/// The user deletes a file here, and MEGA keeps it.
#[test]
fn a_refused_delete_happens_later() {
    let (mut d, proxy) = mega();
    d.put_all_online(&[("Docs/a.txt", "a"), ("Docs/b.txt", "b")], 10_000);
    d.first_sync();
    proxy.refuse(true);
    d.delete_here("Docs/a.txt");
    d.sync().ok();
    assert!(proxy.refused() > 0);
    assert!(d.online().contains_key("Docs/a.txt"));
    // The file does not come back while MEGA refuses.
    let synced = d.sync();
    assert!(!synced.ok);
    let error = "MEGA did not delete \"Docs/a.txt\"";
    assert!(synced.errors().iter().any(|e| e.starts_with(error)));
    assert!(!d.here().contains_key("Docs/a.txt"));
    proxy.refuse(false);
    d.sync().ok();
    d.check(&[("Docs/b.txt", "b")], &[]);
    d.check_settled();
}

/// The user edits a file, and MEGA keeps the old version next to the new one.
/// rclone finds the old one first.
fn edit_that_keeps_the_old_version() -> Drive {
    let (mut d, proxy) = mega();
    d.put_all_online(&[("Docs/a.txt", "old"), ("Docs/b.txt", "b")], 10_000);
    d.first_sync();
    proxy.refuse(true);
    d.put_here("Docs/a.txt", "edited here", 100);
    d.sync().ok();
    assert!(proxy.refused() > 0);
    assert_eq!(d.here()["Docs/a.txt"], "edited here");
    proxy.refuse(false);
    d
}

#[test]
fn an_old_version_does_not_replace_an_edit() {
    let mut d = edit_that_keeps_the_old_version();
    d.sync().ok();
    d.check(&[("Docs/a.txt", "edited here"), ("Docs/b.txt", "b")], &[]);
    d.check_settled();
    assert!(d.saved_account().deleted_online.is_empty());
}

#[test]
fn an_old_version_does_not_replace_an_edit_after_a_restart() {
    let mut d = edit_that_keeps_the_old_version();
    d.take_host().quit();
    d.start_engine(&[]);
    d.wait_sync().ok();
    d.check(&[("Docs/a.txt", "edited here"), ("Docs/b.txt", "b")], &[]);
    d.check_settled();
}

/// The user restores a deleted file online after the sync: it stays.
#[test]
fn a_file_that_comes_back_online_stays() {
    let (mut d, _proxy) = mega();
    d.put_all_online(&[("Docs/a.txt", "a"), ("Docs/b.txt", "b")], 10_000);
    d.first_sync();
    d.delete_here("Docs/a.txt");
    d.sync().ok();
    d.put_online("Docs/a.txt", "a", 10_000);
    d.sync().ok();
    d.check(&[("Docs/a.txt", "a"), ("Docs/b.txt", "b")], &[]);
    d.check_settled();
}
