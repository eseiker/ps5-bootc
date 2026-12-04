//! psboot.ps5.replay_display=1 (an experiment): before amdgpu loads, the display register writes of
//! a trace (`<seconds> w <dword offset> <value>`) again at their pace through BAR5, then colour bars in
//! the buffer they scan out, held for 10 s. Whether U-Boot can light the screen the same way.
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::{Duration, Instant};
use std::{fs, io, ptr, thread};

fn map(f: &fs::File, at: u64, len: usize, prot: i32) -> io::Result<*mut u32> {
    let m = unsafe { libc::mmap(ptr::null_mut(), len, prot, libc::MAP_SHARED, f.as_raw_fd(), at as i64) };
    if m == libc::MAP_FAILED { Err(io::Error::last_os_error()) } else { Ok(m.cast()) }
}

pub fn replay(trace: &Path) -> io::Result<()> {
    let writes: Vec<(f64, usize, u32)> = fs::read_to_string(trace)?
        .lines()
        .filter_map(|l| {
            let mut f = l.split_whitespace();
            let (t, "w", a, v) = (f.next()?, f.next()?, f.next()?, f.next()?) else { return None };
            Some((t.parse().ok()?, usize::from_str_radix(a, 16).ok()?, u32::from_str_radix(v, 16).ok()?))
        })
        .collect();
    let bar = fs::OpenOptions::new().read(true).write(true).open(crate::regdump::gpu()?.join("resource5"))?;
    let len = bar.metadata()?.len() as usize;
    let regs = map(&bar, 0, len, libc::PROT_READ | libc::PROT_WRITE)?;
    let (start, mut at, mut last) = (Instant::now(), Duration::ZERO, writes.first().map_or(0.0, |w| w.0));
    let mut reg = std::collections::HashMap::new();
    for &(t, a, v) in writes.iter().filter(|w| (w.1 + 1) * 4 <= len) {
        // The gaps where amdgpu did other things, at most 100 ms.
        at += Duration::from_secs_f64((t - last).clamp(0.0, 0.1));
        last = t;
        while start.elapsed() < at {
            if at - start.elapsed() > Duration::from_millis(2) {
                thread::sleep(Duration::from_millis(1));
            }
        }
        unsafe { ptr::write_volatile(regs.add(a), v) };
        reg.insert(a, v);
    }
    let get = |a: usize| *reg.get(&a).unwrap_or(&0) as u64;
    // HUBP0's surface address, pitch and viewport.
    let (fb, pitch, h) =
        ((get(0x3acb) << 32) | get(0x3aca), (get(0x3ac7) + 1) as usize, (get(0x3aaa) >> 16 & 0x3fff) as usize);
    crate::log!("display replayed: {} writes; buffer at {fb:#x}, {pitch} px pitch, {h} lines", writes.len());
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
