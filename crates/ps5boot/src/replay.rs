//! psboot.ps5.replay_display=1 (an experiment): before amdgpu loads, the display register writes
//! (`<seconds> w <dword offset> <value>`) and HDMI bridge messages (`<seconds> i <bytes>`, through
//! the experiment kernel's ICC_QUERY_RAW) of a trace again at their pace, then colour bars in the
//! buffer they scan out, held for 10 s. Whether U-Boot can light the screen the same way.
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::{Duration, Instant};
use std::{fs, io, ptr, thread};

fn map(f: &fs::File, at: u64, len: usize, prot: i32) -> io::Result<*mut u32> {
    let m = unsafe { libc::mmap(ptr::null_mut(), len, prot, libc::MAP_SHARED, f.as_raw_fd(), at as i64) };
    if m == libc::MAP_FAILED { Err(io::Error::last_os_error()) } else { Ok(m.cast()) }
}

const ICC_MSG_MAX_SIZE: usize = 0x7f0;
/// _IOWR('I', 0x40, u8[ICC_MSG_MAX_SIZE])
const ICC_QUERY_RAW: libc::c_ulong = (3 << 30) | ((ICC_MSG_MAX_SIZE as libc::c_ulong) << 16) | (0x49 << 8) | 0x40;

enum Step {
    W(usize, u32),
    I(Vec<u8>),
}

pub fn replay(trace: &Path) -> io::Result<()> {
    let steps: Vec<(f64, Step)> = fs::read_to_string(trace)?
        .lines()
        .filter_map(|l| {
            let mut f = l.split_whitespace();
            let (t, op, a) = (f.next()?.parse().ok()?, f.next()?, f.next()?);
            let step = match op {
                "w" => Step::W(usize::from_str_radix(a, 16).ok()?, u32::from_str_radix(f.next()?, 16).ok()?),
                "i" => Step::I(
                    (0..a.len() / 2).filter_map(|i| u8::from_str_radix(&a[i * 2..i * 2 + 2], 16).ok()).collect(),
                ),
                _ => return None,
            };
            Some((t, step))
        })
        .collect();
    let bar = fs::OpenOptions::new().read(true).write(true).open(crate::regdump::gpu()?.join("resource5"))?;
    let len = bar.metadata()?.len() as usize;
    let regs = map(&bar, 0, len, libc::PROT_READ | libc::PROT_WRITE)?;
    let icc = fs::File::open("/dev/icc");
    let (start, mut at, mut last) = (Instant::now(), Duration::ZERO, steps.first().map_or(0.0, |s| s.0));
    let mut reg = std::collections::HashMap::new();
    let mut failed = 0;
    for (t, step) in &steps {
        // The gaps where amdgpu did other things, at most 100 ms.
        at += Duration::from_secs_f64((t - last).clamp(0.0, 0.1));
        last = *t;
        while start.elapsed() < at {
            if at - start.elapsed() > Duration::from_millis(2) {
                thread::sleep(Duration::from_millis(1));
            }
        }
        match step {
            Step::W(a, v) if (a + 1) * 4 <= len => {
                unsafe { ptr::write_volatile(regs.add(*a), *v) };
                reg.insert(*a, *v);
            }
            Step::W(..) => {}
            Step::I(msg) => {
                let mut buf = [0u8; ICC_MSG_MAX_SIZE];
                buf[..msg.len().min(ICC_MSG_MAX_SIZE)].copy_from_slice(&msg[..msg.len().min(ICC_MSG_MAX_SIZE)]);
                let ok = icc
                    .as_ref()
                    .is_ok_and(|f| unsafe { libc::ioctl(f.as_raw_fd(), ICC_QUERY_RAW, buf.as_mut_ptr()) } == 0);
                failed += usize::from(!ok);
            }
        }
    }
    if failed > 0 {
        crate::log!("replay_display: {failed} ICC messages failed ({:?})", icc.err());
    }
    let get = |a: usize| *reg.get(&a).unwrap_or(&0) as u64;
    // HUBP0's surface address, pitch and viewport.
    let (fb, pitch, h) =
        ((get(0x3acb) << 32) | get(0x3aca), (get(0x3ac7) + 1) as usize, (get(0x3aaa) >> 16 & 0x3fff) as usize);
    crate::log!("display replayed: {} steps; buffer at {fb:#x}, {pitch} px pitch, {h} lines", steps.len());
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
    thread::sleep(Duration::from_secs(10));
    Ok(())
}
