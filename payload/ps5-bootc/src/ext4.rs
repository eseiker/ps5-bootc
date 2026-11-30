//! Just enough ext4 to read the ostree .origin files: extents, linear
//! directory blocks (htree directories read the same), no inline data.
use std::fs::File;
use std::os::unix::fs::FileExt;

struct Fs {
    f: File,
    bs: u64,
    ipg: u64,
    isize: u64,
    dsize: u64,
    first: u64,
    is64: bool,
}

fn le(p: &[u8]) -> u64 {
    p.iter().rev().fold(0, |v, &b| v << 8 | b as u64)
}

struct Inode {
    data: Vec<u8>,
    mtime: u64,
    is_dir: bool,
}

impl Fs {
    /// Raw disk devices on PS5 OS only take whole sectors.
    fn rd(&self, n: u64, off: u64) -> Result<Vec<u8>, String> {
        let base = off & !511;
        let len = (off.checked_add(n).ok_or("ext4: bad offset")? - base).div_ceil(512) * 512;
        let mut buf = vec![0; len as usize];
        self.f.read_exact_at(&mut buf, base).map_err(|e| format!("ext4: read: {e}"))?;
        Ok(buf[(off - base) as usize..][..n as usize].to_vec())
    }

    /// Where a block starts; the numbers are the disk's, so they may not fit.
    fn block(&self, n: u64) -> Result<u64, String> {
        n.checked_mul(self.bs).ok_or_else(|| "ext4: bad block number".into())
    }

    fn inode(&self, ino: u64) -> Result<Inode, String> {
        let ino = ino.checked_sub(1).ok_or("ext4: inode 0")?;
        let (g, i) = (ino / self.ipg, ino % self.ipg);
        let gd = self.rd(self.dsize, (self.first + 1) * self.bs + g * self.dsize)?;
        let mut table = le(&gd[8..12]);
        if self.is64 {
            table |= le(&gd[0x28..0x2c]) << 32;
        }
        let ino = self.rd(self.isize, self.block(table)? + i * self.isize)?;
        let flags = le(&ino[0x20..0x24]);
        let size = le(&ino[4..8]) | le(&ino[0x6c..0x70]) << 32;
        if flags & 0x80000 == 0 || flags & 0x1000_0000 != 0 {
            return Err("ext4: not an extent file".into());
        }
        if size > 1 << 20 {
            return Err("ext4: file too big".into());
        }
        let mut data = vec![0; size as usize];
        self.extents(&ino[0x28..0x28 + 60], &mut data, 0)?;
        Ok(Inode { data, mtime: le(&ino[0x10..0x14]), is_dir: le(&ino[..2]) & 0xf000 == 0x4000 })
    }

    fn extents(&self, node: &[u8], out: &mut [u8], level: u32) -> Result<(), String> {
        if le(&node[..2]) != 0xf30a || level > 5 {
            return Err("ext4: bad extent tree".into());
        }
        let (n, depth) = (le(&node[2..4]), le(&node[6..8]));
        if 12 + 12 * n as usize > node.len() {
            return Err("ext4: bad extent tree".into());
        }
        for e in 0..n as usize {
            let x = &node[12 + 12 * e..][..12];
            if depth > 0 {
                let leaf = le(&x[4..8]) | le(&x[8..10]) << 32;
                self.extents(&self.rd(self.bs, self.block(leaf)?)?, out, level + 1)?;
                continue;
            }
            let (lblk, len, start) = (le(&x[..4]), le(&x[4..6]), le(&x[6..8]) << 32 | le(&x[8..12]));
            if len > 32768 {
                continue; // uninitialized: zeros
            }
            for b in 0..len {
                let at = (lblk + b) * self.bs;
                if at >= out.len() as u64 {
                    break;
                }
                let take = (out.len() as u64 - at).min(self.bs);
                out[at as usize..][..take as usize].copy_from_slice(&self.rd(take, self.block(start + b)?)?);
            }
        }
        Ok(())
    }

    fn dir(&self, ino: u64) -> Result<Vec<(String, u64)>, String> {
        let d = self.inode(ino)?;
        if !d.is_dir {
            return Err("ext4: not a directory".into());
        }
        let (d, mut out, mut off) = (d.data, Vec::new(), 0);
        while off + 8 <= d.len() {
            let (child, rec, nlen) = (le(&d[off..off + 4]), le(&d[off + 4..off + 6]) as usize, d[off + 6] as usize);
            if rec < 8 || off + rec > d.len() || 8 + nlen > rec {
                break;
            }
            let name = String::from_utf8_lossy(&d[off + 8..off + 8 + nlen]).into_owned();
            if child != 0 && name != "." && name != ".." {
                out.push((name, child));
            }
            off += rec;
        }
        Ok(out)
    }

    fn lookup(&self, ino: u64, name: &str) -> Result<u64, String> {
        self.dir(ino)?.into_iter().find(|(n, _)| n == name).map(|(_, i)| i).ok_or_else(|| format!("ext4: no {name}"))
    }
}

/// "container-image-reference=ostree-unverified-registry:ghcr.io/..." -> "ghcr.io/..."
fn origin_ref(text: &str) -> Option<String> {
    let v = text.lines().find_map(|l| l.strip_prefix("container-image-reference="))?;
    let r = v.split_once("docker://").or_else(|| v.split_once("registry:"))?.1;
    Some(r.trim().to_string())
}

/// The image of the newest deployment, as `bootc status` shows it.
pub fn image_ref(f: File) -> Result<String, String> {
    let fs0 = Fs { f, bs: 0, ipg: 0, isize: 0, dsize: 0, first: 0, is64: false };
    let sb = fs0.rd(1024, 1024)?;
    if le(&sb[0x38..0x3a]) != 0xef53 {
        return Err("ext4: no superblock".into());
    }
    let is64 = le(&sb[0x60..0x64]) & 0x80 != 0;
    let fs = Fs {
        bs: 1024 << le(&sb[0x18..0x1c]).min(7),
        ipg: le(&sb[0x28..0x2c]),
        isize: le(&sb[0x58..0x5a]),
        first: le(&sb[0x14..0x18]),
        dsize: if is64 { le(&sb[0xfe..0x100]) } else { 32 },
        is64,
        ..fs0
    };
    let dsize = if is64 { 64..=1024 } else { 32..=32 };
    if fs.bs > 65536 || fs.ipg == 0 || !(128..=1024).contains(&fs.isize) || !dsize.contains(&fs.dsize) {
        return Err("ext4: unsupported superblock".into());
    }
    let deploy = fs
        .lookup(2, "ostree")
        .and_then(|o| fs.lookup(o, "deploy"))
        .map_err(|_| "no /ostree/deploy (not a bootc install?)".to_string())?;
    let mut best: Option<(u64, String)> = None;
    for (_, stateroot) in fs.dir(deploy)? {
        let Ok(d) = fs.lookup(stateroot, "deploy") else { continue };
        for (name, ino) in fs.dir(d)? {
            if !name.ends_with(".origin") {
                continue;
            }
            let i = fs.inode(ino)?;
            if let Some(r) = origin_ref(&String::from_utf8_lossy(&i.data)) {
                if best.as_ref().is_none_or(|(t, _)| i.mtime >= *t) {
                    best = Some((i.mtime, r));
                }
            }
        }
    }
    best.map(|(_, r)| r).ok_or_else(|| "no deployment with a container image".into())
}
