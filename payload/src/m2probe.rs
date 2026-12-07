//! Whether PS5 OS shows the M.2 SSD's Linux side as Linux wrote it: the PS5 GPT at LBA 65537 and what each
//! partition holds. Reads only.
#![cfg_attr(not(target_vendor = "sie"), allow(dead_code))]
use ps5_bootc_common::gpt::{PS5_HEADER_LBA, SIGNATURE, crc32, le};
use ps5_bootc_common::probe::{PROBE, fs_in};
use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;

/// Reads go in whole blocks of this, as a device with 4 KiB sectors takes them.
const BLOCK: u64 = 4096;

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn read(f: &File, at: u64, len: usize) -> io::Result<Vec<u8>> {
    let start = at / BLOCK * BLOCK;
    let mut b = vec![0; ((at + len as u64).next_multiple_of(BLOCK) - start) as usize];
    f.read_exact_at(&mut b, start)?;
    Ok(b[(at - start) as usize..][..len].to_vec())
}

/// A partition: its number, name, first and last LBA of the disk.
type Part = (u64, String, u64, u64);

/// The partitions of the GPT header at `lba` of `f`, when its CRCs hold; and the disk LBA the header says it is at.
fn table(f: &File, lba: u64) -> Result<(u64, Vec<Part>), String> {
    let h = read(f, lba * 512, 92).map_err(|e| e.to_string())?;
    if &h[..8] != SIGNATURE {
        return Err(format!("{} (no GPT header)", hex(&h[..16])));
    }
    let mut own = h.clone();
    own[16..20].fill(0);
    if le(&h, 12, 4) != 92 || crc32(&own) as u64 != le(&h, 16, 4) {
        return Err("a GPT header whose CRC is wrong".into());
    }
    let (at, n, size) = (le(&h, 24, 8), le(&h, 80, 4) as usize, le(&h, 84, 4) as usize);
    if size != 128 || n > 1024 {
        return Err(format!("a GPT header with {n} entries of {size} bytes"));
    }
    let e = read(f, (le(&h, 72, 8) + lba - at) * 512, n * size).map_err(|e| e.to_string())?;
    if crc32(&e) as u64 != le(&h, 88, 4) {
        return Err("a GPT header whose entries' CRC is wrong".into());
    }
    let parts = e.chunks(size).enumerate().filter(|(_, e)| e[..16].iter().any(|&b| b != 0));
    let name = |e: &[u8]| {
        let u: Vec<u16> =
            e[56..128].chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
        String::from_utf16_lossy(&u)
    };
    Ok((at, parts.map(|(i, e)| (i as u64 + 1, name(e), le(e, 32, 8), le(e, 40, 8))).collect()))
}

/// What `f` shows, a line at a time to `out`, as each read returns; true when Linux's partition table and file
/// systems come through as written. The GPT is also looked for at LBA 1, for a node that starts where Linux's part
/// of the SSD does.
pub fn describe(f: &File, out: &mut dyn FnMut(String)) -> bool {
    match read(f, 0, 16) {
        Ok(b) => out(format!("LBA 0: {}", hex(&b))),
        Err(e) => {
            out(format!("LBA 0: {e}"));
            return false;
        }
    }
    let mut readable = false;
    for lba in [PS5_HEADER_LBA, 1] {
        let (at, parts) = match table(f, lba) {
            Ok(t) => t,
            Err(e) => {
                out(format!("LBA {lba}: {e}"));
                continue;
            }
        };
        out(format!("LBA {lba}: the PS5 GPT (disk LBA {at}), {} partitions", parts.len()));
        for (n, name, first, last) in parts {
            let fs = read(f, (first + lba - at) * 512, PROBE).map_err(|e| e.to_string());
            let fs = fs.and_then(|b| fs_in(&b).ok_or_else(|| format!("nothing known: {}", hex(&b[..16]))));
            let what = match fs {
                Ok(fs) => {
                    readable = true;
                    format!("{} \"{}\" {}", fs.kind, fs.label, fs.uuid)
                }
                Err(e) => e,
            };
            out(format!("p{n} \"{name}\" LBA {first}..{last}: {what}"));
        }
    }
    readable
}

#[cfg(test)]
mod tests {
    use super::*;
    use ps5_bootc_common::gpt::{ESP, Entry, LINUX_DATA, Layout, write};

    fn lines(f: &File) -> (bool, Vec<String>) {
        let mut v = vec![];
        let ok = describe(f, &mut |l| v.push(l));
        (ok, v)
    }

    const MBR: u64 = 65536;

    /// A sparse M.2 SSD as init lays it out (smaller), with a FAT boot sector on its ESP.
    fn disk(dir: &std::path::Path) -> File {
        let f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(dir.join("m2"))
            .unwrap();
        let last = (96 << 20) / 512 - 1;
        f.set_len((last + 1) * 512).unwrap();
        let guid = "6e9a3d4b-6a52-4b1c-9f43-2f1b7c0e5a11";
        let l = Layout { first_usable: MBR + 2 + 8, last_usable: last - 9, ..Layout::new(512, MBR, last, 32, guid) };
        let part = |n, kind: &str, first, last, name: &str| Entry {
            n,
            kind: kind.into(),
            uuid: guid.into(),
            name: name.into(),
            first_lba: first,
            last_lba: last,
            attrs: 0,
        };
        let parts = [part(1, LINUX_DATA, 67584, 133119, "ps5root-m2"), part(2, ESP, 133120, last - 40, "ps5esp-m2")];
        write(&f, &l, &parts).unwrap();
        let mut boot = vec![0u8; 512];
        boot[3..11].copy_from_slice(b"mkfs.fat");
        boot[0x43..0x47].copy_from_slice(&[0x78, 0x56, 0x34, 0x12]);
        boot[0x47..0x52].copy_from_slice(b"PS5ESP-M2  ");
        boot[0x52..0x5a].copy_from_slice(b"FAT32   ");
        boot[510..].copy_from_slice(&[0x55, 0xaa]);
        f.write_all_at(&boot, 133120 * 512).unwrap();
        f
    }

    #[test]
    fn linux_as_written() {
        let dir = standin::Work::new("m2probe");
        let f = disk(&dir.0);
        let (ok, lines) = lines(&f);
        assert!(ok, "{lines:?}");
        assert!(lines.iter().any(|l| l == "LBA 65537: the PS5 GPT (disk LBA 65537), 2 partitions"), "{lines:?}");
        assert!(lines.iter().any(|l| l.starts_with("p2 \"ps5esp-m2\"") && l.ends_with("vfat \"PS5ESP-M2\" 1234-5678")));
        assert!(lines.iter().any(|l| l.starts_with("p1 \"ps5root-m2\"") && l.contains("nothing known")));
        assert!(lines.iter().any(|l| l.starts_with("LBA 1:") && l.ends_with("(no GPT header)")));
    }

    #[test]
    fn a_node_that_starts_at_linux() {
        let dir = standin::Work::new("m2probe-part");
        let whole = disk(&dir.0);
        let mut b = vec![0; whole.metadata().unwrap().len() as usize - (MBR * 512) as usize];
        whole.read_exact_at(&mut b, MBR * 512).unwrap();
        std::fs::write(dir.p("part"), b).unwrap();
        let (ok, lines) = lines(&File::open(dir.p("part")).unwrap());
        assert!(ok && lines.iter().any(|l| l == "LBA 1: the PS5 GPT (disk LBA 65537), 2 partitions"), "{lines:?}");
    }

    #[test]
    fn scrambled() {
        let dir = standin::Work::new("m2probe-scrambled");
        let f = disk(&dir.0);
        f.write_all_at(&[0xa5; 4096], MBR * 512).unwrap();
        let (ok, lines) = lines(&f);
        assert!(!ok && lines.iter().any(|l| l.starts_with("LBA 65537: a5a5")), "{lines:?}");
    }
}
