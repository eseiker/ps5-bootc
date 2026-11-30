//! The loader's files out of the start of a disk image: its GPT names the
//! FAT32 partition "ps5boot", which comes first, so only the start of the
//! download is needed. Files by their 8.3 names.
use crate::registry::{Image, partition};
use std::collections::HashMap;
use std::io::Read;

pub const NAMES: [&str; 5] = ["bzImage", "initrd.img", "install.img", "cmdline.txt", "vram.txt"];

fn le(p: &[u8]) -> u64 {
    p.iter().rev().fold(0, |v, &b| v << 8 | b as u64)
}

/// "initrd.img" -> "INITRD  IMG"
fn short_name(name: &str) -> [u8; 11] {
    let (base, ext) = name.split_once('.').unwrap_or((name, ""));
    let mut out = [b' '; 11];
    for (i, b) in base.bytes().take(8).enumerate() {
        out[i] = b.to_ascii_uppercase();
    }
    for (i, b) in ext.bytes().take(3).enumerate() {
        out[8 + i] = b.to_ascii_uppercase();
    }
    out
}

enum Parse {
    Need(u64),
    Done(HashMap<&'static str, Vec<u8>>),
}

fn parse(f: &[u8], part_size: u64) -> Result<Parse, String> {
    if f.len() < 512 {
        return Ok(Parse::Need(512));
    }
    if le(&f[11..13]) != 512 || f[510..512] != [0x55, 0xaa] || le(&f[17..19]) != 0 || &f[82..90] != b"FAT32   " {
        return Err("the ps5boot partition is not FAT32".into());
    }
    let (spc, rsvd, nfats, fatsz, root) = (f[13] as u64, le(&f[14..16]), f[16] as u64, le(&f[36..40]), le(&f[44..48]));
    if spc == 0 || rsvd == 0 || nfats == 0 || fatsz == 0 {
        return Err("bad FAT32 boot sector".into());
    }
    let (csize, fat0) = (spc * 512, rsvd * 512);
    let data = (rsvd + nfats * fatsz) * 512;
    let nclus = (part_size - data) / csize + 2;
    let len = f.len() as u64;
    if fat0 + fatsz * 512 > len {
        return Ok(Parse::Need(fat0 + fatsz * 512));
    }
    let next = |c: u64| {
        let n = le(&f[(fat0 + 4 * c) as usize..][..4]) & 0x0fff_ffff;
        if (2..nclus).contains(&n) { n } else { 0 }
    };
    let at = |c: u64| data + (c - 2) * csize;

    // The root directory, a cluster chain.
    let mut found: Vec<(&'static str, u64, u64)> = Vec::new();
    let (mut c, mut steps) = (root, 0);
    'dir: loop {
        steps += 1;
        if c < 2 || c >= nclus || steps > nclus {
            return Err("bad root directory chain".into());
        }
        if at(c) + csize > len {
            return Ok(Parse::Need(at(c) + csize));
        }
        for d in f[at(c) as usize..][..csize as usize].chunks(32) {
            if d[0] == 0 {
                break 'dir;
            }
            if d[0] == 0xe5 || d[11] & 0x0f == 0x0f || d[11] & 0x18 != 0 {
                continue;
            }
            if let Some(n) = NAMES.iter().find(|n| d[..11] == short_name(n)) {
                found.push((n, le(&d[20..22]) << 16 | le(&d[26..28]), le(&d[28..32])));
            }
        }
        c = next(c);
        if c == 0 {
            break;
        }
    }

    // Every file must be in memory, cluster by cluster.
    let mut files = HashMap::new();
    for (name, first, size) in found {
        let mut out = Vec::with_capacity(size as usize);
        let (mut c, mut steps) = (first, 0);
        while (out.len() as u64) < size {
            steps += 1;
            if c < 2 || steps > nclus {
                return Err(format!("bad cluster chain of {name}"));
            }
            if at(c) + csize > len {
                return Ok(Parse::Need(at(c) + csize));
            }
            let n = (size - out.len() as u64).min(csize);
            out.extend_from_slice(&f[at(c) as usize..][..n as usize]);
            c = next(c);
        }
        files.insert(name, out);
    }
    Ok(Parse::Done(files))
}

pub fn boot_files(img: &mut Image) -> Result<HashMap<&'static str, Vec<u8>>, String> {
    let io = |e: std::io::Error| format!("download: {e}");
    let mut gpt = vec![0; 1 << 20];
    img.read_exact(&mut gpt).map_err(io)?;
    let (start, size) = partition(&gpt, "ps5boot")?;
    img.skip(start - gpt.len() as u64).map_err(io)?;
    let keep = size.min(256 << 20);
    let mut fat = Vec::new();
    loop {
        match parse(&fat, size)? {
            Parse::Done(files) => return Ok(files),
            Parse::Need(n) if n > keep => {
                return Err(format!("the boot files are not in the first {} MiB of the FAT", keep >> 20));
            }
            Parse::Need(n) => {
                let have = fat.len();
                fat.resize(n.max(have as u64 + (8 << 20)).min(keep) as usize, 0);
                img.read_exact(&mut fat[have..]).map_err(io)?;
            }
        }
    }
}
