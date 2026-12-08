//! A client for VConsole2, the remote console of Valve's Source 2 games (Counter-Strike 2 run
//! with `-tools`): console commands in, console output back, over TCP on the same machine.
//! Nothing is loaded into the game: it is the console Valve's own tools talk to.
//!
//! The wire format is not documented by Valve. It follows the MIT-licensed CS2RemoteConsole
//! (theokyr), corrected against Counter-Strike 2 itself (December 2026): a chunk is a 4-byte
//! type (`CMND`, `PRNT`, `CVRB`…), a u16 version, a u32 total length (header included) and a
//! u16 handle, all big-endian, then the body. The u32 matters: the game's list of variables
//! (`CVRB`) is a single chunk of about 750 KB.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

/// The port VConsole2 listens on by default.
pub const DEFAULT_PORT: u16 = 29000;
const HEADER: usize = 12;
/// The version the game puts on its own chunks (`PRNT`, `CHAN`…), sent back on commands.
const VERSION: [u8; 2] = [0x00, 0xD4];
/// Most a chunk may weigh: the variables list is under 1 MB.
const MAX_CHUNK: usize = 16 << 20;
/// The line that ends the history the game replays to a new client.
const HISTORY_END: &str = "End VConsole Buffered Messages";

/// One chunk from the game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunk {
    pub kind: String,
    pub body: Vec<u8>,
}

impl Chunk {
    /// The text of a `PRNT` (console output) chunk: after the channel id and 24 bytes the
    /// format does not explain, a NUL-terminated string.
    pub fn printed(&self) -> Option<String> {
        if self.kind != "PRNT" {
            return None;
        }
        let text = self.body.get(28..)?;
        let end = text.iter().position(|&b| b == 0).unwrap_or(text.len());
        Some(String::from_utf8_lossy(&text[..end]).trim_end().to_string())
    }
}

/// The bytes of a `CMND` chunk running `command` in the game's console.
pub fn command_packet(command: &str) -> Result<Vec<u8>, String> {
    if command.contains(['\0', '\n', '\r']) {
        return Err("a console command is one line, without NUL".into());
    }
    let total = HEADER + command.len() + 1;
    if total > u16::MAX as usize {
        return Err("console command too long".into());
    }
    let mut p = Vec::with_capacity(total);
    p.extend_from_slice(b"CMND");
    p.extend_from_slice(&VERSION);
    p.extend_from_slice(&(total as u32).to_be_bytes());
    p.extend_from_slice(&[0, 0]);
    p.extend_from_slice(command.as_bytes());
    p.push(0);
    Ok(p)
}

#[derive(Debug)]
pub struct Console {
    stream: TcpStream,
}

impl Console {
    /// Connects to the console of the game on this machine.
    pub fn connect(port: u16) -> Result<Self, String> {
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).map_err(|e| {
            format!("no game console on 127.0.0.1:{port} ({e}): start Counter-Strike 2 with -tools (its Workshop Tools mode)")
        })?;
        Ok(Self { stream })
    }

    /// A second handle on the same connection (one thread reads, another sends).
    pub fn try_clone(&self) -> Result<Self, String> {
        Ok(Self { stream: self.stream.try_clone().map_err(|e| format!("console: {e}"))? })
    }

    pub fn send(&mut self, command: &str) -> Result<(), String> {
        self.stream.write_all(&command_packet(command)?).map_err(|e| format!("console: {e}"))
    }

    /// The next chunk, or `None` if none came within `wait`.
    pub fn read(&mut self, wait: Duration) -> Result<Option<Chunk>, String> {
        self.stream.set_read_timeout(Some(wait.max(Duration::from_millis(1)))).map_err(|e| e.to_string())?;
        let mut head = [0u8; HEADER];
        match self.stream.read_exact(&mut head) {
            Ok(()) => {}
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => return Ok(None),
            Err(e) => return Err(format!("console: {e}")),
        }
        let len = u32::from_be_bytes([head[6], head[7], head[8], head[9]]) as usize;
        if !(HEADER..=MAX_CHUNK).contains(&len) {
            return Err(format!("console: a chunk of {len} bytes ({}): not the expected format", String::from_utf8_lossy(&head[..4])));
        }
        let mut body = vec![0u8; len - HEADER];
        // The rest of a chunk follows at once: a longer wait, so a slow body is not cut.
        self.stream.set_read_timeout(Some(Duration::from_secs(5))).map_err(|e| e.to_string())?;
        self.stream.read_exact(&mut body).map_err(|e| format!("console: {e}"))?;
        Ok(Some(Chunk { kind: String::from_utf8_lossy(&head[..4]).into_owned(), body }))
    }

    /// Reads past what the game replays on connecting: its console so far, up to a line
    /// `End VConsole Buffered Messages` (or `wait` without it).
    pub fn skip_history(&mut self, wait: Duration) -> Result<(), String> {
        let end = Instant::now() + wait;
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            match self.read(left)? {
                Some(c) if c.printed().is_some_and(|t| t.contains(HISTORY_END)) => return Ok(()),
                Some(_) => {}
                None => return Ok(()),
            }
        }
        Ok(())
    }

    /// The console's output lines for `window`.
    pub fn output(&mut self, window: Duration) -> Result<Vec<String>, String> {
        let end = Instant::now() + window;
        let mut lines = Vec::new();
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            match self.read(left)? {
                Some(c) => lines.extend(c.printed().filter(|t| !t.is_empty())),
                None => break,
            }
        }
        Ok(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn prnt(text: &str) -> Vec<u8> {
        let mut body = vec![0u8; 28];
        body.extend_from_slice(text.as_bytes());
        body.push(0);
        let mut c = b"PRNT".to_vec();
        c.extend_from_slice(&VERSION);
        c.extend_from_slice(&((HEADER + body.len()) as u32).to_be_bytes());
        c.extend_from_slice(&[0, 0]);
        c.extend_from_slice(&body);
        c
    }

    #[test]
    fn the_command_packet() {
        let p = command_packet("bot_add").unwrap();
        assert_eq!(&p[..4], b"CMND");
        assert_eq!(u32::from_be_bytes([p[6], p[7], p[8], p[9]]) as usize, p.len());
        assert_eq!((&p[12..19], p[19]), (&b"bot_add"[..], 0));
        assert!(command_packet("a\nb").is_err());
        assert!(command_packet(&"x".repeat(70_000)).is_err());
    }

    /// Against a stand-in server: the command arrives whole, the output comes back.
    #[test]
    fn a_command_and_its_output() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        let game = std::thread::spawn(move || {
            let (mut s, _) = server.accept().unwrap();
            s.write_all(&prnt("an old line")).unwrap();
            s.write_all(&prnt("=== End VConsole Buffered Messages ===")).unwrap();
            let mut head = [0u8; HEADER];
            s.read_exact(&mut head).unwrap();
            let mut body = vec![0u8; u32::from_be_bytes([head[6], head[7], head[8], head[9]]) as usize - HEADER];
            s.read_exact(&mut body).unwrap();
            // Sent in two pieces, as TCP may deliver them.
            let reply = prnt(&format!("ran {}", String::from_utf8_lossy(&body[..body.len() - 1])));
            s.write_all(&reply[..5]).unwrap();
            std::thread::sleep(Duration::from_millis(50));
            s.write_all(&reply[5..]).unwrap();
            // A chunk longer than 64 KB, as the game's variables list is.
            let mut big = b"CVRB\0\x02".to_vec();
            big.extend_from_slice(&(HEADER as u32 + 100_000).to_be_bytes());
            big.extend_from_slice(&[0, 0]);
            big.resize(HEADER + 100_000, 7);
            s.write_all(&big).unwrap();
            s.write_all(&prnt("after the variables")).unwrap();
            std::thread::sleep(Duration::from_millis(300));
        });
        let mut c = Console::connect(port).unwrap();
        c.skip_history(Duration::from_secs(2)).unwrap();
        c.send("status").unwrap();
        assert_eq!(c.output(Duration::from_millis(250)).unwrap(), vec!["ran status".to_string(), "after the variables".to_string()]);
        game.join().unwrap();
    }

    #[test]
    fn no_console() {
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        assert!(Console::connect(port).unwrap_err().contains("-tools"));
    }
}
