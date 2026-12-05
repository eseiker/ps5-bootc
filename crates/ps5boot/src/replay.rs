//! psboot.ps5.replay_display=1 (an experiment): before amdgpu loads, the display register writes
//! (`<seconds> w <dword offset> <value>`, with its reads of named registers as `r` lines) and HDMI bridge messages (`<seconds> i <bytes>`, through
//! the experiment kernel's ICC_QUERY_RAW) of a trace again at their pace, then colour bars in the
//! buffer they scan out, held for 5 s. Whether U-Boot can light the screen the same way.
//! psboot.ps5.replay_display=<n> replays only the first n steps, <a>-<n> too. The power LED (blue 1,
//! white 2, orange 4) counts 1 to 7 through steps a to n, to find the step a hang is in.
//! psboot.ps5.replay_log=<a>-<b> logs each step from a to b before it runs (slowly: each line reaches the disk).
//! psboot.ps5.replay_icc=0 sends no bridge messages; after the first that fails it sends no more.
//! What happened goes to replay.log beside the boot files on the FAT as it happens: a hang keeps it too.
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::{Duration, Instant};
use std::{fs, io, ptr, thread};

fn map(f: &fs::File, at: u64, len: usize, prot: i32) -> io::Result<*mut u32> {
    let m = unsafe { libc::mmap(ptr::null_mut(), len, prot, libc::MAP_SHARED, f.as_raw_fd(), at as i64) };
    if m == libc::MAP_FAILED { Err(io::Error::last_os_error()) } else { Ok(m.cast()) }
}

/// The log next to the boot files, written through at once: the next step may hang the PS5.
struct Log(Option<fs::File>, Instant);

impl Log {
    fn open() -> Self {
        // The USB drive may not be there yet.
        let f = (0..20).find_map(|_| {
            crate::fat::create("replay.log").ok().or_else(|| {
                thread::sleep(Duration::from_millis(500));
                None
            })
        });
        if f.is_none() {
            crate::log!("replay_display: no FAT for the log");
        }
        Log(f, Instant::now())
    }

    fn line(&mut self, s: &str) {
        use io::Write;
        if let Some(f) = &mut self.0 {
            let _ = writeln!(f, "{:8.3} {s}", self.1.elapsed().as_secs_f64());
            let _ = f.sync_all();
        }
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

/// _IOWR('I', 0x41, struct icc_psp_guest): arg, cmd, before, after, polls.
const ICC_PSP_GUEST: u32 = (3 << 30) | (20 << 16) | (0x49 << 8) | 0x41;

const ICC_MSG_MAX_SIZE: usize = 0x7f0;
/// _IOWR('I', 0x40, u8[ICC_MSG_MAX_SIZE])
const ICC_QUERY_RAW: u32 = (3 << 30) | ((ICC_MSG_MAX_SIZE as u32) << 16) | (0x49 << 8) | 0x40;

enum Step {
    W(usize, u32),
    /// What amdgpu read: AUX replies and status polls move the hardware on.
    R(usize),
    I(Vec<u8>),
    /// The PSP message (argument, command) from an SVM guest, as the VBIOS sends it: from here it reads all ones.
    G(u32, u32),
    /// Until the bits under the mask are the value: the VBIOS's wait for the PSP (MP0 C2PMSG_33) to set the PHY's rate.
    /// A mask of 0 only logs the register.
    P(usize, u32, u32),
}

/// The LED as the shim's icc_led sets it.
fn led(icc: &io::Result<fs::File>, c: u8) {
    let mut buf = [0u8; ICC_MSG_MAX_SIZE];
    buf[1] = 9;
    buf[2] = 0x20;
    buf[8] = 12 + 25;
    buf[12] = 3;
    for i in 0..3 {
        let on = if c & 1 << i != 0 { 0xff } else { 0 };
        buf[16 + 7 * i..23 + 7 * i].copy_from_slice(&[0x10 + i as u8, 1, 2, on, 5, 3, 0]);
    }
    if let Ok(f) = icc {
        unsafe { libc::ioctl(f.as_raw_fd(), ICC_QUERY_RAW as libc::Ioctl, buf.as_mut_ptr()) };
    }
}

/// Gives up waiting after 60 s and lets amdgpu load.
pub fn replay(trace: &Path, from: usize, n: usize) {
    let trace = trace.to_path_buf();
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || tx.send(run(&trace, from, n)));
    match rx.recv_timeout(Duration::from_secs(60)) {
        Ok(r) => {
            // psboot mounts it read-only later, which a read-write mount of it refuses.
            crate::fat::close();
            if let Err(e) = r {
                crate::log!("replay_display: {e}");
            }
        }
        Err(_) => crate::log!("replay_display: still running after 60 s"),
    }
}

/// psboot.ps5.<key>=<a>-<b>,...
fn ranges(key: &str) -> Vec<(usize, usize)> {
    let v = psboot_core::option(key).unwrap_or_default();
    v.split(',')
        .filter_map(|r| r.split_once('-'))
        .filter_map(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)))
        .collect()
}

fn run(trace: &Path, from: usize, n: usize) -> io::Result<()> {
    let mut log = Log::open();
    let r = steps(trace, from, n, &mut log);
    log.line(&format!("end: {r:?}"));
    r
}

fn steps(trace: &Path, from: usize, n: usize, log: &mut Log) -> io::Result<()> {
    let steps: Vec<(f64, Step)> = fs::read_to_string(trace)?
        .lines()
        .filter_map(|l| {
            let mut f = l.split_whitespace();
            let (t, op, a) = (f.next()?.parse().ok()?, f.next()?, f.next()?);
            let step = match op {
                "r" => Step::R(usize::from_str_radix(a, 16).ok()?),
                "g" => Step::G(u32::from_str_radix(a, 16).ok()?, u32::from_str_radix(f.next()?, 16).ok()?),
                "p" => Step::P(
                    usize::from_str_radix(a, 16).ok()?,
                    u32::from_str_radix(f.next()?, 16).ok()?,
                    u32::from_str_radix(f.next()?, 16).ok()?,
                ),
                "w" => Step::W(usize::from_str_radix(a, 16).ok()?, u32::from_str_radix(f.next()?, 16).ok()?),
                "i" => Step::I(
                    (0..a.len() / 2).filter_map(|i| u8::from_str_radix(&a[i * 2..i * 2 + 2], 16).ok()).collect(),
                ),
                _ => return None,
            };
            Some((t, step))
        })
        .collect();
    let all = n == 1 || n >= steps.len();
    let steps = &steps[..if all { steps.len() } else { n }];
    let bar = fs::OpenOptions::new().read(true).write(true).open(crate::regdump::gpu()?.join("resource5"))?;
    let len = bar.metadata()?.len() as usize;
    let regs = map(&bar, 0, len, libc::PROT_READ | libc::PROT_WRITE)?;
    let icc = fs::File::open("/dev/icc");
    let mut send_icc = psboot_core::option("ps5.replay_icc").as_deref() != Some("0");
    log.line(&format!("steps {from}-{}, bar {len:#x}, icc {:?}, sending {send_icc}", steps.len(), icc.as_ref().err()));
    led(&icc, 1);
    let mut shown = 1;
    let (start, mut at, mut last) = (Instant::now(), Duration::ZERO, steps.first().map_or(0.0, |s| s.0));
    let mut reg = std::collections::HashMap::new();
    let mut failed = false;
    let skip = ranges("ps5.replay_skip");
    // Each step there before it runs: the last line is the one that hung.
    let each = ranges("ps5.replay_log");
    let within = |r: &[(usize, usize)], i: usize| r.iter().any(|&(a, b)| (a..=b).contains(&(i + 1)));
    for (i, (t, step)) in steps.iter().enumerate() {
        let from = from.clamp(1, steps.len()) - 1;
        let c = 1 + (i.saturating_sub(from) * 7 / (steps.len() - from)) as u8;
        if i % 500 == 0 {
            log.line(&format!("step {}", i + 1));
        }
        if c != shown {
            log.line(&format!("step {}: led {c}", i + 1));
            led(&icc, c);
            shown = c;
        }
        // The gaps where amdgpu did other things, at most 100 ms.
        at += Duration::from_secs_f64((t - last).clamp(0.0, 0.1));
        last = *t;
        // Duration subtraction panics below zero, and a panic aborts ps5boot (PID 1's child, so the menu).
        loop {
            let left = at.saturating_sub(start.elapsed());
            if left.is_zero() {
                break;
            }
            if left > Duration::from_millis(2) {
                thread::sleep(Duration::from_millis(1));
            }
        }
        if within(&skip, i) {
            continue;
        }
        if within(&each, i) {
            log.line(&match step {
                Step::W(a, v) => format!("{} w {a:05x} {v:08x}", i + 1),
                Step::R(a) => format!("{} r {a:05x}", i + 1),
                Step::P(a, ..) => format!("{} p {a:05x}", i + 1),
                Step::G(..) => format!("{} g", i + 1),
                Step::I(_) => format!("{} i", i + 1),
            });
        }
        match step {
            Step::W(a, v) if (a + 1) * 4 <= len => {
                unsafe { ptr::write_volatile(regs.add(*a), *v) };
                reg.insert(*a, *v);
            }
            Step::R(a) if (a + 1) * 4 <= len => {
                unsafe { ptr::read_volatile(regs.add(*a)) };
            }
            Step::P(a, m, v) if (a + 1) * 4 <= len => {
                let since = Instant::now();
                let mut got = unsafe { ptr::read_volatile(regs.add(*a)) };
                // All ones: nothing answered the read.
                let done = |g: u32| g & m == *v && g != u32::MAX;
                while *m != 0 && !done(got) && since.elapsed() < Duration::from_millis(500) {
                    thread::sleep(Duration::from_micros(100));
                    got = unsafe { ptr::read_volatile(regs.add(*a)) };
                }
                log.line(&format!("step {}: {got:08x} after {:?}", i + 1, since.elapsed()));
                // What follows needs it: the PHY's clock, without which its registers hang the PS5.
                if *m != 0 && !done(got) {
                    return Err(io::Error::other(format!("step {}: {a:05x} stayed {got:08x}", i + 1)));
                }
            }
            Step::G(arg, cmd) => {
                let mut g = [*arg, *cmd, 0, 0, 0];
                let r = icc.as_ref().map_err(|e| io::Error::new(e.kind(), e.to_string())).and_then(|f| {
                    match unsafe { libc::ioctl(f.as_raw_fd(), ICC_PSP_GUEST as libc::Ioctl, g.as_mut_ptr()) } {
                        0 => Ok(()),
                        _ => Err(io::Error::last_os_error()),
                    }
                });
                log.line(&format!("step {}: psp {r:?}: {:08x} before, {:08x} after {} polls", i + 1, g[2], g[3], g[4]));
                if r.is_err() || g[3] == u32::MAX || g[3] & 1 << 31 == 0 {
                    return Err(io::Error::other(format!("step {}: the PSP did not answer", i + 1)));
                }
            }
            Step::W(..) | Step::R(..) | Step::P(..) => {}
            Step::I(_) if !send_icc => {}
            Step::I(msg) => {
                let Ok(f) = &icc else { continue };
                let k = msg.len().min(ICC_MSG_MAX_SIZE);
                let mut buf = [0u8; ICC_MSG_MAX_SIZE];
                buf[..k].copy_from_slice(&msg[..k]);
                log.line(&format!("step {}: icc {}", i + 1, hex(&msg[..k.min(32)])));
                let sent = Instant::now();
                let r = unsafe { libc::ioctl(f.as_raw_fd(), ICC_QUERY_RAW as libc::Ioctl, buf.as_mut_ptr()) };
                let e = if r == 0 { None } else { Some(io::Error::last_os_error()) };
                let reply = usize::from(u16::from_le_bytes([buf[8], buf[9]])).clamp(12, 32);
                log.line(&format!("  {e:?} in {:?}, reply {}", sent.elapsed(), hex(&buf[..reply])));
                if e.is_some() {
                    // A timeout holds the channel 12 s, and the power button and amdgpu wait behind it.
                    failed = true;
                    send_icc = false;
                }
            }
        }
    }
    if failed {
        crate::log!("replay_display: an ICC message failed, sent no more");
    }
    let get = |a: usize| *reg.get(&a).unwrap_or(&0) as u64;
    // HUBP0's surface address, pitch and viewport.
    let (fb, pitch, h) =
        ((get(0x3acb) << 32) | get(0x3aca), (get(0x3ac7) + 1) as usize, (get(0x3aaa) >> 16 & 0x3fff) as usize);
    let s = format!("display replayed: {} steps; buffer at {fb:#x}, {pitch} px pitch, {h} lines", steps.len());
    log.line(&s);
    crate::log!("{s}");
    if !all {
        return Ok(());
    }
    log.line("colour bars");
    if fb != 0 && h != 0 {
        let mem = fs::OpenOptions::new().read(true).write(true).custom_flags(libc::O_SYNC).open("/dev/mem")?;
        let px = map(&mem, fb, pitch * h * 4, libc::PROT_WRITE)?;
        const BARS: [u32; 8] = [0xffffff, 0xffff00, 0x00ffff, 0x00ff00, 0xff00ff, 0xff0000, 0x0000ff, 0x000000];
        for y in 0..h {
            for x in 0..pitch {
                unsafe { ptr::write_volatile(px.add(y * pitch + x), BARS[x * 8 / pitch]) };
            }
        }
    }
    log.line("colour bars drawn");
    thread::sleep(Duration::from_secs(5));
    Ok(())
}
