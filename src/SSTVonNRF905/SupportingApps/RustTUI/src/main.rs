mod link;
use link::*;
use ratatui::{crossterm::event::{self, Event, KeyCode, KeyEventKind}, prelude::*, widgets::*};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::{fs, path::PathBuf, time::{Duration, Instant, SystemTime, UNIX_EPOCH}};

const CFG: u8 = 9; // handled by the local modem, never transmitted

enum Cmd { Send(String, Vec<u8>), Radio(u8, u8) }
enum Msg { Log(String), Progress(usize, usize), Saved }

#[derive(Clone)]
struct Settings { dir: String, size: u32, quality: u8, channel: u8, power: u8 }
impl Settings {
    fn load() -> Self {
        let mut s = Settings { dir: "images".into(), size: 320, quality: 60, channel: 108, power: 0 };
        for l in fs::read_to_string("sstv.conf").unwrap_or_default().lines() {
            if let Some((k, v)) = l.split_once('=') { s.set(k, v); }
        }
        s
    }
    fn set(&mut self, k: &str, v: &str) -> bool {
        let n: Option<u32> = v.parse().ok();
        match (k, n) {
            ("dir", _) if !v.is_empty() => self.dir = v.into(),
            ("size", Some(n @ 16..=1920)) => self.size = n,
            ("quality", Some(n @ 0..=100)) => self.quality = n as u8,
            // 433.1 - 434.7 MHz only
            ("channel", Some(n @ 107..=123)) => self.channel = n as u8,
            ("power", Some(n @ 0..=3)) => self.power = n as u8,
            _ => return false,
        }
        true
    }
    fn save(&self) {
        let _ = fs::write("sstv.conf", format!("dir={}\nsize={}\nquality={}\nchannel={}\npower={}\n",
            self.dir, self.size, self.quality, self.channel, self.power));
    }
    fn images(&self) -> Vec<PathBuf> {
        let mut v: Vec<_> = fs::read_dir(&self.dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
        v.sort();
        v.reverse(); // newest first (names start with a timestamp)
        v
    }
}

/// Resize and re-encode as JPEG; quality 0 sends the original file untouched.
fn prepare(path: &str, s: &Settings) -> Res<(String, Vec<u8>)> {
    let p = PathBuf::from(path);
    let name = p.file_name().ok_or("bad path")?.to_string_lossy().into_owned();
    if s.quality == 0 { return Ok((name, fs::read(p)?)); }
    let mut img = image::open(&p)?;
    if img.width() > s.size || img.height() > s.size { img = img.thumbnail(s.size, s.size); }
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, s.quality).encode_image(&img.to_rgb8())?;
    let stem = p.file_stem().ok_or("bad path")?.to_string_lossy().into_owned();
    Ok((format!("{stem}.jpg"), out))
}

fn transmit(m: &mut Modem, name: &str, file: &[u8], tx: &Sender<Msg>) -> Res<()> {
    if file.is_empty() || file.len() > CHUNK * 65535 { return Err("file empty or too big".into()); }
    let n = name.as_bytes();
    let mut head = (file.len() as u32).to_le_bytes().to_vec();
    head.extend(crc32(file).to_le_bytes());
    head.extend(&n[n.len().saturating_sub(CHUNK - 8)..]);
    let (mut resent, mut status, start) = (0, 0, Instant::now());
    m.deliver(START, 0, &head, ACK_START, &mut resent)?;
    for (i, c) in file.chunks(CHUNK).enumerate() {
        status = m.deliver(DATA, i as u16, c, ACK_DATA, &mut resent)?;
        tx.send(Msg::Progress(i * CHUNK + c.len(), file.len()))?;
    }
    if status != 1 { return Err("receiver got a damaged file".into()); }
    tx.send(Msg::Log(format!("Sent {name}: {:.0} s, {resent} resends", start.elapsed().as_secs_f32())))?;
    Ok(())
}

#[derive(Default)]
struct Rx { head: Vec<u8>, file: Vec<u8>, next: u16, status: u8 }

fn worker(mut m: Modem, cmds: Receiver<Cmd>, tx: Sender<Msg>) -> Res<()> {
    let mut rx = Rx::default();

    let mut heard = Instant::now();
    loop {
        match cmds.try_recv() {
            Ok(Cmd::Radio(ch, pw)) => {
                m.send(CFG, 0, &[ch, pw])?;
                let ok = matches!(m.recv(Duration::from_millis(500))?, Some(f) if f.kind == CFG);
                tx.send(Msg::Log(if ok { format!("Radio: channel {ch}, power {pw}") }
                    else { "Modem did not confirm radio settings (patch firmware)".into() }))?;
            }
            Ok(Cmd::Send(name, file)) => if let Err(e) = transmit(&mut m, &name, &file, &tx) {
                tx.send(Msg::Log(format!("Send failed: {e}")))?;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => return Ok(()),
            Err(_) => {}
        }
        if !rx.head.is_empty() && rx.status == 0 && heard.elapsed() > Duration::from_secs(15) {
            rx = Rx::default();
            tx.send(Msg::Log("Incoming transfer timed out".into()))?;
        }
        let Some(f) = m.recv(Duration::from_millis(50))? else { continue };
        heard = Instant::now();
        match f.kind {
            START if f.data.len() > 8 => {
                if rx.head != f.data || rx.next == 0 {
                    rx = Rx { head: f.data, ..Default::default() };
                    tx.send(Msg::Log("Incoming image...".into()))?;
                }
                m.send(ACK_START, 0, &[])?;
            }
            DATA if !rx.head.is_empty() && f.seq == rx.next && rx.status == 0 => {
                rx.file.extend(&f.data);
                rx.next = rx.next.wrapping_add(1);
                let size = u32::from_le_bytes(rx.head[0..4].try_into()?) as usize;
                if rx.file.len() >= size {
                    let ok = rx.file.len() == size && crc32(&rx.file).to_le_bytes() == rx.head[4..8];
                    rx.status = 2;
                    if ok {
                        let name: String = String::from_utf8_lossy(&rx.head[8..]).chars()
                            .map(|c| if c.is_ascii_alphanumeric() || ".-_".contains(c) { c } else { '_' }).collect();
                        let time = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
                        let dir = Settings::load().dir; // setting changes apply at once
                        let out = PathBuf::from(&dir).join(format!("{time}_{name}"));
                        match fs::create_dir_all(&dir).and_then(|_| fs::write(&out, &rx.file)) {
                            Ok(()) => { rx.status = 1; tx.send(Msg::Saved)?; }
                            Err(e) => tx.send(Msg::Log(format!("Save failed: {e}")))?,
                        }
                    }
                }
                tx.send(Msg::Progress(rx.file.len().min(size), size))?;
                m.send(ACK_DATA, f.seq, &[rx.status])?;
            }
            DATA if !rx.head.is_empty() && f.seq < rx.next => m.send(ACK_DATA, f.seq, &[rx.status])?,
            _ => {}
        }
    }
}

/// Draw with half blocks: two pixels per cell, works in any true-colour terminal.
fn preview(img: &image::DynamicImage, area: Rect, buf: &mut Buffer) {
    let small = img.thumbnail(area.width as u32, area.height as u32 * 2).to_rgb8();
    for y in 0..small.height().div_ceil(2) {
        for x in 0..small.width() {
            let c = |dy: u32| { let p = small.get_pixel(x, (y * 2 + dy).min(small.height() - 1)); Color::Rgb(p[0], p[1], p[2]) };
            buf[(area.x + x as u16, area.y + y as u16)].set_char('▀').set_fg(c(0)).set_bg(c(1));
        }
    }
}

fn main() -> Res<()> {
    let port = std::env::args().nth(1).ok_or("usage: sstv <port>")?;
    let modem = Modem::open(&port)?;
    let mut set = Settings::load();
    set.save();
    let (cmd_tx, cmd_rx) = channel();
    let (msg_tx, msg_rx) = channel();
    std::thread::spawn(move || {
        if let Err(e) = worker(modem, cmd_rx, msg_tx.clone()) {
            let _ = msg_tx.send(Msg::Log(format!("Modem error: {e}")));
        }
    });
    cmd_tx.send(Cmd::Radio(set.channel, set.power))?;

    let mut term = ratatui::init();
    let (mut input, mut log, mut progress) = (String::new(), Vec::<String>::new(), (0, 1));
    let mut list = ListState::default().with_selected(Some(0));
    let mut files = set.images();
    let mut shown: Option<(PathBuf, image::DynamicImage)> = None;
    loop {
        for msg in msg_rx.try_iter() {
            match msg {
                Msg::Log(s) => log.push(s),
                Msg::Progress(a, b) => progress = (a, b),
                Msg::Saved => { files = set.images(); list.select(Some(0)); log.push("Image received".into()); }
            }
        }
        let current = list.selected().and_then(|i| files.get(i));
        if current != shown.as_ref().map(|s| &s.0) {
            shown = current.and_then(|p| Some((p.clone(), image::open(p).ok()?)));
        }
        term.draw(|f| {
            let [top, bar, logs, line] = Layout::vertical([Constraint::Min(8), Constraint::Length(1),
                Constraint::Length(6), Constraint::Length(3)]).areas(f.area());
            let [bank, view] = Layout::horizontal([Constraint::Length(30), Constraint::Min(10)]).areas(top);
            let names = files.iter().map(|p| p.file_name().unwrap_or_default().to_string_lossy().into_owned());
            f.render_stateful_widget(List::new(names).highlight_symbol("> ").block(Block::bordered().title("Image bank")), bank, &mut list);
            let block = Block::bordered().title(format!("size {}  quality {}  ch {} ({:.1} MHz)  power {}  dir {}",
                set.size, set.quality, set.channel, 422.4 + set.channel as f32 / 10.0, set.power, set.dir));
            let inner = block.inner(view);
            f.render_widget(block, view);
            if let Some((_, img)) = &shown { preview(img, inner, f.buffer_mut()); }
            f.render_widget(Gauge::default().ratio(progress.0 as f64 / progress.1.max(1) as f64)
                .label(format!("{}/{} B", progress.0, progress.1)), bar);
            let tail: Vec<Line> = log.iter().skip(log.len().saturating_sub(4)).map(|s: &String| s.as_str().into()).collect();
            f.render_widget(Paragraph::new(tail).block(Block::bordered().title("Log")), logs);
            f.render_widget(Paragraph::new(input.as_str()).block(Block::bordered()
                .title("send <path> | resend | size N | quality 0-100 | channel 107-123 | power 0-3 | dir <path> | quit")), line);
        })?;
        if !event::poll(Duration::from_millis(100))? { continue; }
        match event::read()? {
            Event::Paste(s) => input.push_str(&s),
            Event::Key(k) if k.kind == KeyEventKind::Press => match k.code {
                KeyCode::Esc => break,
                KeyCode::Up => list.select_previous(),
                KeyCode::Down => list.select_next(),
                KeyCode::Backspace => { input.pop(); }
                KeyCode::Char(c) => input.push(c),
                KeyCode::Enter => {
                    let text = std::mem::take(&mut input);
                    let (word, arg) = text.trim().split_once(' ').unwrap_or((text.trim(), ""));
                    let path = match word {
                        "quit" => break,
                        "send" => Some(arg.trim_matches(['\'', '"']).to_string()),
                        "resend" => shown.as_ref().map(|s| s.0.display().to_string()),
                        _ => {
                            if set.set(word, arg) {
                                set.save();
                                files = set.images();
                                if word == "channel" || word == "power" { cmd_tx.send(Cmd::Radio(set.channel, set.power))?; }
                            } else { log.push(format!("Unknown command or value: {text}")); }
                            None
                        }
                    };
                    if let Some(p) = path {
                        match prepare(&p, &set) {
                            Ok((n, data)) => { log.push(format!("Queued {n}, {} B", data.len())); cmd_tx.send(Cmd::Send(n, data))?; }
                            Err(e) => log.push(format!("Cannot open {p}: {e}")),
                        }
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }
    ratatui::restore();
    Ok(())
}
