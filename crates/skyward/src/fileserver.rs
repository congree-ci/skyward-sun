//! The phone's storage offered over FTP to a computer on the same network:
//! started as the recovery starts, and asked for the address the pages say
//! to connect to.

use skyward_net::ftp::Server;
use std::sync::OnceLock;

/// The port the server is asked for first; it takes the next free one.
const PORT: u16 = 2121;

/// The network the address is read from: the one the WLAN joined.
const INTERFACE: &str = "wlan0";

static SERVER: OnceLock<Server> = OnceLock::new();

/// Start the server over `root`, once. Nothing is started where one already
/// runs or where the port cannot be taken.
pub fn start(root: &str) {
    if SERVER.get().is_some() {
        return;
    }
    match Server::start(root, PORT) {
        Ok(server) => {
            let _ = skyward_sys::kmsg(&format!("FTP over {root} on port {}", server.port()));
            let _ = SERVER.set(server);
        }
        Err(e) => {
            let _ = skyward_sys::kmsg(&format!("FTP over {root} did not start: {e:#}"));
        }
    }
}

/// Where a computer connects, once a network is joined; none until then.
pub fn url() -> Option<String> {
    let server = SERVER.get()?;
    let address = skyward_net::iface::address(INTERFACE).ok()?;
    Some(format!("ftp://{address}:{}", server.port()))
}

/// How many computers are connected now.
pub fn sessions() -> usize {
    SERVER.get().map(Server::sessions).unwrap_or(0)
}
