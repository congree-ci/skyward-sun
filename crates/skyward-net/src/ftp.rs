//! An FTP server the phone's storage is offered over, for a computer on the
//! same network to copy packages and backups to and from: the commands a
//! client needs to list a folder, read a file and write one, over the
//! passive data connections every client opens.
//!
//! The server is anonymous and writes anywhere under its root: the recovery
//! it runs in already hands out a root shell over ADB, so a password here
//! would guard nothing. It binds the first free port from `port` up on every
//! interface, and reports the one it took, so the page can say where to
//! connect.

use anyhow::{Context, Result};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Seek, SeekFrom, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream, SocketAddr};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// A server running on `port` up, serving `root`.
pub struct Server {
    port: u16,
    stop: Arc<AtomicBool>,
    sessions: Arc<AtomicUsize>,
}

impl Server {
    /// Take the first free port from `port` up, and listen on it.
    pub fn start(root: impl Into<PathBuf>, port: u16) -> Result<Server> {
        let root = root.into();
        let root = fs::canonicalize(&root).unwrap_or(root);
        let mut chosen = None;
        for port in port..port.saturating_add(16) {
            match TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)) {
                Ok(listener) => {
                    chosen = Some(listener);
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => continue,
                Err(e) => return Err(e).with_context(|| format!("listen on port {port}")),
            }
        }
        let listener = chosen.context("no free port to listen on")?;
        let port = listener.local_addr()?.port();
        let stop = Arc::new(AtomicBool::new(false));
        let sessions = Arc::new(AtomicUsize::new(0));
        {
            let (stop, sessions) = (stop.clone(), sessions.clone());
            let listener = listener.try_clone().context("clone the listener")?;
            thread::Builder::new()
                .name("ftp".into())
                .spawn(move || accept_loop(listener, root, stop, sessions))
                .context("start the FTP thread")?;
        }
        Ok(Server { port, stop, sessions })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// How many connections are open now.
    pub fn sessions(&self) -> usize {
        self.sessions.load(Ordering::Relaxed)
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        // A connection of its own wakes the accept loop, which then sees the
        // flag and ends.
        let _ = TcpStream::connect((Ipv4Addr::LOCALHOST, self.port));
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

fn accept_loop(listener: TcpListener, root: PathBuf, stop: Arc<AtomicBool>, sessions: Arc<AtomicUsize>) {
    for stream in listener.incoming() {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let Ok(stream) = stream else { continue };
        let root = root.clone();
        let sessions = sessions.clone();
        let stop = stop.clone();
        sessions.fetch_add(1, Ordering::Relaxed);
        thread::Builder::new()
            .name("ftp-conn".into())
            .spawn(move || {
                let _ = serve(stream, &root, &stop);
                sessions.fetch_sub(1, Ordering::Relaxed);
            })
            .ok();
    }
}

/// One client: its commands, its folder, and the data connection it opens.
fn serve(stream: TcpStream, root: &Path, stop: &AtomicBool) -> Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(300))).ok();
    let mut out = stream.try_clone().context("clone the control connection")?;
    let local = stream.local_addr().context("read the control connection's address")?;
    let _cwd = PathBuf::new();
    let mut session = Session { cwd_path: PathBuf::new(), data: None, rest: 0, rename: None, root: root.to_path_buf(), local };
    reply(&mut out, "220 Skyward FTP ready")?;
    let reader = BufReader::new(stream.try_clone().context("clone the control connection")?);
    for line in reader.lines() {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let Ok(line) = line else { break };
        let line = line.trim_end_matches(['\r', '\n']);
        let (verb, arg) = match line.split_once(' ') {
            Some((v, a)) => (v.to_ascii_uppercase(), a.to_string()),
            None => (line.to_ascii_uppercase(), String::new()),
        };
        if !handle(&verb, &arg, &mut session, &mut out)? {
            break;
        }
    }
    Ok(())
}

struct Session {
    /// The folder the client is in, from the root.
    cwd_path: PathBuf,
    /// The listening socket of the data connection the client asked for,
    /// waiting for it to connect.
    data: Option<TcpListener>,
    /// Where the next read or write starts, as REST set it.
    rest: u64,
    /// The file a rename is of, once RNFR has named one.
    rename: Option<PathBuf>,
    root: PathBuf,
    local: SocketAddr,
}

fn handle(verb: &str, arg: &str, s: &mut Session, out: &mut TcpStream) -> Result<bool> {
    match verb {
        "USER" => reply(out, "331 Any password will do")?,
        "PASS" => reply(out, "230 Logged in")?,
        "SYST" => reply(out, "215 UNIX Type: L8")?,
        "FEAT" => {
            out.write_all(b"211-Features:\r\n SIZE\r\n MDTM\r\n REST STREAM\r\n UTF8\r\n EPSV\r\n PASV\r\n211 End\r\n")?;
        }
        "OPTS" => reply(out, "200 OPTS UTF8 ON")?,
        "TYPE" => reply(out, "200 Type set")?,
        "MODE" => reply(out, "200 Mode set")?,
        "STRU" => reply(out, "200 Structure set")?,
        "NOOP" => reply(out, "200 OK")?,
        "PWD" | "XPWD" => reply(out, &format!("257 \"{}\"", s.cwd().display()))?,
        "CWD" | "XCWD" => match s.resolve(arg, out)? {
            Some(path) if path.is_dir() => {
                s.set_cwd(path);
                reply(out, "250 Directory changed")?
            }
            Some(_) => reply(out, "550 Not a directory")?,
            None => {}
        },
        "CDUP" => {
            s.up();
            reply(out, "250 Directory changed")?;
        }
        "PASV" => {
            let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).context("open a data port")?;
            let port = listener.local_addr()?.port();
            s.data = Some(listener);
            let ip = s.local.ip();
            reply(out, &format!("227 Entering Passive Mode ({},{},{},{},{},{})", oct(ip)[0], oct(ip)[1], oct(ip)[2], oct(ip)[3], port >> 8, port & 0xff))?;
        }
        "EPSV" => {
            let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).context("open a data port")?;
            let port = listener.local_addr()?.port();
            s.data = Some(listener);
            reply(out, &format!("229 Entering Extended Passive Mode (|||{port}|)"))?;
        }
        "LIST" | "NLST" => {
            let names_only = verb == "NLST";
            let path = match s.resolve(&if arg.is_empty() { ".".into() } else { arg.to_string() }, out)? {
                Some(p) => p,
                None => return Ok(true),
            };
            let listing = if path.is_dir() { s.listing(&path, names_only) } else { s.listing_of(&path, names_only) };
            match listing {
                Ok(text) => {
                    reply(out, "150 Here comes the listing")?;
                    send_text(out, s, &text)?;
                }
                Err(e) => reply(out, &format!("550 {e}"))?,
            }
        }
        "RETR" => {
            let Some(path) = s.resolve(arg, out)? else { return Ok(true) };
            match File::open(&path) {
                Ok(mut file) => {
                    let size = file.metadata().map(|m| m.len()).unwrap_or(0);
                    if s.rest > 0 {
                        file.seek(SeekFrom::Start(s.rest)).ok();
                    }
                    s.rest = 0;
                    reply(out, &format!("150 Opening data connection ({size} bytes)"))?;
                    send_file(out, s, file)?;
                }
                Err(e) => reply(out, &format!("550 {e}"))?,
            }
        }
        "STOR" | "APPE" => {
            let Some(path) = s.resolve(arg, out)? else { return Ok(true) };
            let mut options = OpenOptions::new();
            options.write(true).create(true);
            if verb == "APPE" {
                options.append(true);
            } else {
                options.truncate(true);
            }
            match options.open(&path) {
                Ok(mut file) => {
                    reply(out, "150 Ok to send data")?;
                    match receive_into(s, &mut file) {
                        Ok(_) => reply(out, "226 Transfer complete")?,
                        Err(e) => reply(out, &format!("426 {e}"))?,
                    }
                }
                Err(e) => reply(out, &format!("550 {e}"))?,
            }
        }
        "DELE" => match s.resolve(arg, out)? {
            Some(path) if path.is_file() => match fs::remove_file(&path) {
                Ok(()) => reply(out, "250 Deleted")?,
                Err(e) => reply(out, &format!("550 {e}"))?,
            },
            Some(_) => reply(out, "550 Not a file")?,
            None => {}
        },
        "MKD" | "XMKD" => if let Some(path) = s.resolve(arg, out)? { match fs::create_dir(&path) {
            Ok(()) => reply(out, &format!("257 \"{}\" created", s.cwd().display()))?,
            Err(e) => reply(out, &format!("550 {e}"))?,
        } },
        "RMD" | "XRMD" => if let Some(path) = s.resolve(arg, out)? { match fs::remove_dir(&path) {
            Ok(()) => reply(out, "250 Removed")?,
            Err(e) => reply(out, &format!("550 {e}"))?,
        } },
        "RNFR" => match s.resolve(arg, out)? {
            Some(path) if path.exists() => {
                s.rename = Some(path);
                reply(out, "350 Ready for the new name")?
            }
            Some(_) => reply(out, "550 Not found")?,
            None => {}
        },
        "RNTO" => match (s.rename.take(), s.resolve(arg, out)?) {
            (Some(from), Some(to)) => match fs::rename(&from, &to) {
                Ok(()) => reply(out, "250 Renamed")?,
                Err(e) => reply(out, &format!("550 {e}"))?,
            },
            _ => reply(out, "503 RNFR first")?,
        },
        "SIZE" => if let Some(path) = s.resolve(arg, out)? { match fs::metadata(&path) {
            Ok(m) => reply(out, &format!("213 {}", m.len()))?,
            Err(e) => reply(out, &format!("550 {e}"))?,
        } },
        "MDTM" => if let Some(path) = s.resolve(arg, out)? { match fs::metadata(&path).and_then(|m| m.modified()) {
            Ok(time) => reply(out, &format!("213 {}", stamp(time)))?,
            Err(e) => reply(out, &format!("550 {e}"))?,
        } },
        "REST" => {
            s.rest = arg.trim().parse().unwrap_or(0);
            reply(out, "350 Restarting at that byte")?;
        }
        "ABOR" => reply(out, "226 Aborted")?,
        "QUIT" => {
            reply(out, "221 Bye")?;
            return Ok(false);
        }
        _ => reply(out, "502 Not implemented")?,
    }
    Ok(true)
}

impl Session {
    fn cwd(&self) -> &Path {
        &self.cwd_path
    }

    fn set_cwd(&mut self, path: PathBuf) {
        self.cwd_path = path;
    }

    fn up(&mut self) {
        self.cwd_path.pop();
    }

    /// The path `arg` names, from the session's folder; `None` when it
    /// leaves the root, having told the client so.
    fn resolve(&mut self, arg: &str, out: &mut TcpStream) -> Result<Option<PathBuf>> {
        let arg = arg.trim().trim_matches('"');
        let name = arg.strip_prefix('/').unwrap_or(arg);
        let base = if arg.starts_with('/') { PathBuf::new() } else { self.cwd_path.clone() };
        let joined: PathBuf = base.join(name);
        let mut clean = PathBuf::new();
        for part in joined.components() {
            match part {
                Component::ParentDir => {
                    if !clean.pop() {
                        reply(out, "550 Outside the folder")?;
                        return Ok(None);
                    }
                }
                Component::CurDir => {}
                Component::Normal(p) => clean.push(p),
                Component::RootDir | Component::Prefix(_) => {}
            }
        }
        Ok(Some(self.root.join(clean)))
    }

    /// A folder's rows, as `ls -l` writes them.
    fn listing(&self, dir: &Path, names_only: bool) -> Result<String> {
        let mut entries: Vec<_> = fs::read_dir(dir).with_context(|| format!("read {}", dir.display()))?.filter_map(|e| e.ok()).collect();
        entries.sort_by_key(|e| e.file_name());
        let mut text = String::new();
        for entry in entries {
            let name = entry.file_name().to_string_lossy().to_string();
            if names_only {
                text.push_str(&name);
                text.push_str("\r\n");
                continue;
            }
            let meta = entry.metadata();
            let (size, when, mode) = match &meta {
                Ok(m) => {
                    let mode = if m.is_dir() { "drwxr-xr-x" } else { "-rw-r--r--" };
                    let when = m.modified().map(stamp_ls).unwrap_or_else(|_| "Jan  1 00:00".into());
                    (m.len(), when, mode)
                }
                Err(_) => (0, "Jan  1 00:00".into(), "-rw-r--r--"),
            };
            text.push_str(&format!("{mode} 1 ftp ftp {size:>12} {when} {name}\r\n"));
        }
        Ok(text)
    }

    fn listing_of(&self, file: &Path, names_only: bool) -> Result<String> {
        let name = file.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        if names_only {
            return Ok(format!("{name}\r\n"));
        }
        let meta = fs::metadata(file)?;
        let when = meta.modified().map(stamp_ls).unwrap_or_else(|_| "Jan  1 00:00".into());
        Ok(format!("-rw-r--r-- 1 ftp ftp {:>12} {when} {name}\r\n", meta.len()))
    }
}

fn oct(ip: std::net::IpAddr) -> [u8; 4] {
    match ip {
        std::net::IpAddr::V4(v4) => v4.octets(),
        std::net::IpAddr::V6(_) => [127, 0, 0, 1],
    }
}

fn reply(out: &mut TcpStream, line: &str) -> Result<()> {
    out.write_all(line.as_bytes())?;
    out.write_all(b"\r\n")?;
    out.flush()?;
    Ok(())
}

fn accept_data(s: &mut Session) -> Result<TcpStream> {
    let listener = s.data.take().context("no data connection was asked for")?;
    listener.set_nonblocking(false)?;
    let (stream, _) = listener.accept()?;
    Ok(stream)
}

fn send_text(out: &mut TcpStream, s: &mut Session, text: &str) -> Result<()> {
    match accept_data(s) {
        Ok(mut stream) => {
            stream.write_all(text.as_bytes())?;
            stream.flush().ok();
            drop(stream);
            reply(out, "226 Transfer complete")?;
        }
        Err(e) => reply(out, &format!("425 {e}"))?,
    }
    Ok(())
}

fn send_file(out: &mut TcpStream, s: &mut Session, mut file: File) -> Result<()> {
    match accept_data(s) {
        Ok(mut stream) => {
            std::io::copy(&mut file, &mut stream).context("send the file")?;
            stream.flush().ok();
            drop(stream);
            reply(out, "226 Transfer complete")?;
        }
        Err(e) => reply(out, &format!("425 {e}"))?,
    }
    Ok(())
}

fn receive_into(s: &mut Session, file: &mut File) -> Result<u64> {
    let mut stream = accept_data(s)?;
    let copied = std::io::copy(&mut stream, file).context("receive the file")?;
    file.flush().ok();
    Ok(copied)
}

fn stamp(time: SystemTime) -> String {
    let secs = time.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let (y, mo, d, h, mi, se) = civil(secs);
    format!("{y:04}{mo:02}{d:02}{h:02}{mi:02}{se:02}")
}

fn stamp_ls(time: SystemTime) -> String {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let secs = time.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let (_, mo, d, h, mi, _) = civil(secs);
    format!("{} {:>2} {h:02}:{mi:02}", MONTHS[(mo as usize).saturating_sub(1).min(11)], d)
}

/// The calendar date of `secs` since the epoch, as (year, month, day, hour,
/// minute, second), in UTC.
fn civil(secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (h, mi, se) = ((rem / 3600) as u32, ((rem % 3600) / 60) as u32, (rem % 60) as u32);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d, h, mi, se)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, Read};

    /// A client of the server: what it writes, and the replies it reads, in
    /// order.
    struct Client {
        out: TcpStream,
        replies: BufReader<TcpStream>,
    }

    impl Client {
        fn connect(port: u16) -> Client {
            let out = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
            let replies = BufReader::new(out.try_clone().unwrap());
            let mut c = Client { out, replies };
            assert!(c.line().starts_with("220"), "the greeting comes first");
            c
        }

        /// One reply, read as it comes.
        fn line(&mut self) -> String {
            let mut text = String::new();
            self.replies.read_line(&mut text).unwrap();
            text.trim_end().to_string()
        }

        fn cmd(&mut self, line: &str) -> String {
            self.out.write_all(format!("{line}\r\n").as_bytes()).unwrap();
            self.out.flush().unwrap();
            self.line()
        }

        /// A passive data connection, opened as the reply names it.
        fn data(&mut self) -> TcpStream {
            let reply = self.cmd("PASV");
            let inside = reply.split('(').nth(1).expect(&reply);
            let inside = inside.split(')').next().unwrap();
            let parts: Vec<u16> = inside.split(',').map(|p| p.parse().unwrap()).collect();
            TcpStream::connect((Ipv4Addr::LOCALHOST, parts[4] * 256 + parts[5])).unwrap()
        }
    }

    fn start(dir: &Path) -> Server {
        Server::start(dir, 0).expect("the server starts")
    }

    #[test]
    fn a_client_logs_in_lists_reads_and_writes() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("hello.txt"), b"hello").unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        let server = start(dir.path());
        let mut client = Client::connect(server.port());

        assert!(client.cmd("USER x").starts_with("331"));
        assert!(client.cmd("PASS y").starts_with("230"));
        assert!(client.cmd("PWD").starts_with("257"));

        let mut data = client.data();
        assert!(client.cmd("LIST").starts_with("150"));
        let mut listing = String::new();
        data.read_to_string(&mut listing).unwrap();
        assert!(listing.contains("hello.txt"), "{listing}");
        assert!(listing.contains("sub"), "{listing}");
        assert!(client.line().starts_with("226"), "the transfer ends after the listing");

        let mut data = client.data();
        assert!(client.cmd("RETR hello.txt").starts_with("150"));
        let mut body = String::new();
        data.read_to_string(&mut body).unwrap();
        assert_eq!(body, "hello");
        assert!(client.line().starts_with("226"));

        let mut data = client.data();
        assert!(client.cmd("STOR new.txt").starts_with("150"));
        data.write_all(b"written over FTP").unwrap();
        drop(data);
        assert!(client.line().starts_with("226"));
        assert_eq!(fs::read(dir.path().join("new.txt")).unwrap(), b"written over FTP");

        assert!(client.cmd("RETR ../../etc/passwd").starts_with("550"), "nothing outside the root");
        assert!(client.cmd("MKD made").starts_with("257"));
        assert!(dir.path().join("made").is_dir());
        assert!(client.cmd("QUIT").starts_with("221"));
        server.stop();
    }

    #[test]
    fn the_calendar_is_right() {
        assert_eq!(civil(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(civil(1_700_000_000), (2023, 11, 14, 22, 13, 20));
    }
}
