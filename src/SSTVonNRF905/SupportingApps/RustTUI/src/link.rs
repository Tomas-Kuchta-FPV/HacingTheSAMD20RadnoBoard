use serialport::SerialPort;
use std::io::{Read, Write};
use std::time::{Duration, Instant};

// Frame: magic, type, seq (u16 LE), len, data[25], crc16 (LE) = 32 bytes
pub const FRAME: usize = 32;
pub const CHUNK: usize = 25;
const MAGIC: u8 = 0xA5;
pub const START: u8 = 1; // size u32, crc32 u32, file name
pub const DATA: u8 = 2;
pub const ACK_START: u8 = 3;
pub const ACK_DATA: u8 = 4; // data[0]: 0 = more, 1 = file OK, 2 = file damaged
const TIMEOUT: Duration = Duration::from_millis(200);
const RETRIES: u32 = 50;

pub type Res<T> = Result<T, Box<dyn std::error::Error>>;

fn crc16(data: &[u8]) -> u16 {
    data.iter().fold(0xFFFF, |mut crc, &b| {
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x1021 } else { crc << 1 };
        }
        crc
    })
}

pub fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |mut crc, &b| {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
        crc
    })
}

pub struct Frame {
    pub kind: u8,
    pub seq: u16,
    pub data: Vec<u8>,
}

pub struct Modem {
    port: Box<dyn SerialPort>,
    buf: Vec<u8>,
}

impl Modem {
    pub fn open(path: &str) -> Res<Self> {
        let port = serialport::new(path, 115_200)
            .timeout(Duration::from_millis(10))
            .open()?;
        port.clear(serialport::ClearBuffer::All)?;
        Ok(Modem { port, buf: Vec::new() })
    }

    pub fn send(&mut self, kind: u8, seq: u16, data: &[u8]) -> Res<()> {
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
    pub fn recv(&mut self, wait: Duration) -> Res<Option<Frame>> {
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
    pub fn deliver(&mut self, kind: u8, seq: u16, data: &[u8], ack: u8, progress: &mut u32) -> Res<u8> {
        for attempt in 0..RETRIES {
            if attempt > 0 {
                *progress += 1;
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

