//! Lossless file transfer over the NRF905 serial modems (stop-and-wait).
use serialport::SerialPort;
use std::io::{Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

// Frame: magic, type, seq (u16 LE), len, data[25], crc16 (LE) = 32 bytes
const FRAME: usize = 32;
const CHUNK: usize = 25;
const MAGIC: u8 = 0xA5;
const START: u8 = 1; // size u32, crc32 u32, file name
const DATA: u8 = 2;
const ACK_START: u8 = 3;
const ACK_DATA: u8 = 4; // data[0]: 0 = more, 1 = file OK, 2 = file damaged
const TIMEOUT: Duration = Duration::from_millis(200);
const RETRIES: u32 = 50;

type Res<T> = Result<T, Box<dyn std::error::Error>>;

fn crc16(data: &[u8]) -> u16 {
    data.iter().fold(0xFFFF, |mut crc, &b| {
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x1021 } else { crc << 1 };
        }
        crc
    })
}

fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |mut crc, &b| {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
        crc
    })
}

struct Frame {
    kind: u8,
    seq: u16,
    data: Vec<u8>,
}

struct Modem {
    port: Box<dyn SerialPort>,
    buf: Vec<u8>,
}

impl Modem {
    fn open(path: &str) -> Res<Self> {
        let port = serialport::new(path, 115_200)
            .timeout(Duration::from_millis(10))
            .open()?;
        port.clear(serialport::ClearBuffer::All)?;
        Ok(Modem { port, buf: Vec::new() })
    }

    fn send(&mut self, kind: u8, seq: u16, data: &[u8]) -> Res<()> {
        let mut f = [0u8; FRAME];
        f[0] = MAGIC;
        f[1] = kind;
        f[2..4].copy_from_slice(&seq.to_le_bytes());
        f[4] = data.len() as u8;
        f[5..5 + data.len()].copy_from_slice(data);
        let crc = crc16(&f[..30]);
        f[30..].copy_from_slice(&crc.to_le_bytes());
        self.port.write_all(&f)?;
        Ok(())
    }

    /// Next valid frame, or None after `wait`. Skips junk byte by byte.
    fn recv(&mut self, wait: Duration) -> Res<Option<Frame>> {
        let end = Instant::now() + wait;
        loop {
            while self.buf.len() >= FRAME {
                let f = &self.buf[..FRAME];
                let len = f[4] as usize;
                if f[0] == MAGIC && len <= CHUNK && crc16(&f[..30]).to_le_bytes() == f[30..] {
                    let frame = Frame {
                        kind: f[1],
                        seq: u16::from_le_bytes([f[2], f[3]]),
                        data: f[5..5 + len].to_vec(),
                    };
                    self.buf.drain(..FRAME);
                    return Ok(Some(frame));
                }
                self.buf.remove(0);
            }
            if Instant::now() >= end {
                return Ok(None);
            }
            let mut tmp = [0u8; 64];
            match self.port.read(&mut tmp) {
                Ok(n) => self.buf.extend_from_slice(&tmp[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// Send until the matching ACK arrives; returns its status byte.
    fn deliver(&mut self, kind: u8, seq: u16, data: &[u8], ack: u8, resent: &mut u32) -> Res<u8> {
        for attempt in 0..RETRIES {
            if attempt > 0 {
                *resent += 1;
            }
            self.send(kind, seq, data)?;
            let end = Instant::now() + TIMEOUT;
            while let Some(f) = self.recv(end.saturating_duration_since(Instant::now()))? {
                if f.kind == ack && f.seq == seq {
                    return Ok(f.data.first().copied().unwrap_or(0));
                }
            }
        }
        Err("no answer from the other side (is `receive` running?)".into())
    }
}

fn progress(done: usize, total: usize, since: Instant) {
    let filled = done * 30 / total;
    let speed = done as f64 / since.elapsed().as_secs_f64().max(0.001);
    eprint!(
        "\r[{}{}] {done}/{total} B  {speed:.0} B/s ",
        "#".repeat(filled),
        "-".repeat(30 - filled)
    );
}

fn send(port: &str, path: &str) -> Res<()> {
    let file = std::fs::read(path)?;
    let chunks = file.len().div_ceil(CHUNK);
    if chunks == 0 || chunks > u16::MAX as usize {
        return Err("file must be between 1 byte and 1.6 MB".into());
    }
    let name = Path::new(path).file_name().ok_or("bad file name")?;
    let name = name.to_string_lossy().into_owned().into_bytes();
    let mut head = Vec::new();
    head.extend_from_slice(&(file.len() as u32).to_le_bytes());
    head.extend_from_slice(&crc32(&file).to_le_bytes());
    head.extend_from_slice(&name[name.len().saturating_sub(CHUNK - 8)..]); // keep the extension

    let mut modem = Modem::open(port)?;
    let mut resent = 0;
    modem.deliver(START, 0, &head, ACK_START, &mut resent)?;

    let start = Instant::now();
    let mut status = 0;
    for (i, chunk) in file.chunks(CHUNK).enumerate() {
        status = modem.deliver(DATA, i as u16, chunk, ACK_DATA, &mut resent)?;
        progress((i * CHUNK + chunk.len()).min(file.len()), file.len(), start);
    }
    eprintln!();
    if status != 1 {
        return Err("receiver reports a damaged file".into());
    }
    println!("OK: verified by receiver, {resent} packets resent");
    Ok(())
}

fn receive(port: &str) -> Res<()> {
    let mut modem = Modem::open(port)?;
    eprintln!("Waiting for a file...");

    let head = loop {
        match modem.recv(Duration::from_secs(1))? {
            Some(f) if f.kind == START && f.data.len() > 8 => break f.data,
            _ => {}
        }
    };
    let size = u32::from_le_bytes(head[0..4].try_into()?) as usize;
    let want = u32::from_le_bytes(head[4..8].try_into()?);
    let name: String = String::from_utf8_lossy(&head[8..])
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || ".-_".contains(c) { c } else { '_' })
        .collect();
    let out = format!("received_{name}");
    modem.send(ACK_START, 0, &[])?;

    let mut file = Vec::with_capacity(size.min(2_000_000));
    let mut next: u16 = 0;
    let mut status = 0u8;
    let start = Instant::now();
    loop {
        // After the last chunk, linger in case our final ACK got lost.
        let wait = Duration::from_secs(if status == 0 { 30 } else { 3 });
        let Some(f) = modem.recv(wait)? else {
            if status != 0 {
                break;
            }
            return Err("sender went silent".into());
        };
        match f.kind {
            START if next == 0 => modem.send(ACK_START, 0, &[])?,
            DATA if f.seq == next && status == 0 => {
                file.extend_from_slice(&f.data);
                next = next.wrapping_add(1);
                if file.len() >= size {
                    status = if file.len() == size && crc32(&file) == want { 1 } else { 2 };
                }
                modem.send(ACK_DATA, f.seq, &[status])?;
                progress(file.len().min(size), size.max(1), start);
            }
            DATA if f.seq < next => modem.send(ACK_DATA, f.seq, &[status])?,
            _ => {}
        }
    }
    eprintln!();
    if status != 1 {
        return Err("checksum mismatch, file not saved".into());
    }
    std::fs::write(&out, &file)?;
    println!("OK: saved {out} ({size} bytes)");
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args[..] {
        ["send", port, file] => send(port, file),
        ["receive", port] => receive(port),
        _ => Err("usage: sstv send <port> <file> | sstv receive <port>".into()),
    };
    if let Err(e) = result {
        eprintln!("\nerror: {e}");
        std::process::exit(1);
    }
}
