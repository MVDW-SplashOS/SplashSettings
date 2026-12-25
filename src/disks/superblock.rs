//! How full a file system is that is not mounted: its superblock knows.

use std::io::{Read, Seek, SeekFrom};

fn at(f: &mut (impl Read + Seek), offset: u64, len: usize) -> Option<Vec<u8>> {
    let mut b = vec![0; len];
    f.seek(SeekFrom::Start(offset)).ok()?;
    f.read_exact(&mut b).ok()?;
    Some(b)
}

fn n(b: &[u8], offset: usize, len: usize) -> u64 {
    b[offset..offset + len].iter().rev().fold(0, |n, b| n << 8 | u64::from(*b))
}

/// (used, left) in bytes.
pub fn usage(f: &mut (impl Read + Seek)) -> Option<(u64, u64)> {
    ext(f).or_else(|| btrfs(f)).or_else(|| exfat(f)).or_else(|| fat(f))
}

fn ext(f: &mut (impl Read + Seek)) -> Option<(u64, u64)> {
    let b = at(f, 1024, 1024)?;
    if n(&b, 0x38, 2) != 0xef53 {
        return None;
    }
    let block = 1024u64.checked_shl(n(&b, 0x18, 4) as u32).filter(|b| (1024..=65536).contains(b))?;
    let high = |at| if n(&b, 0x60, 4) & 0x80 != 0 { n(&b, at, 4) << 32 } else { 0 };
    let (all, kept, free) = (n(&b, 4, 4) + high(0x150), n(&b, 8, 4) + high(0x154), n(&b, 0xc, 4) + high(0x158));
    Some((all.checked_sub(free)?.checked_mul(block)?, free.saturating_sub(kept).checked_mul(block)?))
}

fn btrfs(f: &mut (impl Read + Seek)) -> Option<(u64, u64)> {
    let b = at(f, 65536, 0x100)?;
    let (all, used) = (n(&b, 0x70, 8), n(&b, 0x78, 8));
    (b[0x40..0x48] == *b"_BHRfS_M").then(|| all.checked_sub(used).map(|left| (used, left)))?
}

/// The device's number in a btrfs: not always 1.
pub fn btrfs_device(f: &mut (impl Read + Seek)) -> Option<u64> {
    let b = at(f, 65536, 0x100)?;
    (b[0x40..0x48] == *b"_BHRfS_M").then(|| n(&b, 0xc9, 8))
}

fn exfat(f: &mut (impl Read + Seek)) -> Option<(u64, u64)> {
    let b = at(f, 0, 512)?;
    let percent = u64::from(b[112]);
    if b[3..11] != *b"EXFAT   " || percent > 100 {
        return None;
    }
    let all = n(&b, 72, 8).checked_shl(u32::from(b[108])).filter(|a| *a < 1 << 60)?;
    let used = all / 100 * percent;
    Some((used, all - used))
}

fn fat(f: &mut (impl Read + Seek)) -> Option<(u64, u64)> {
    let b = at(f, 0, 512)?;
    // (FAT32 alone says how much is free)
    if b[510..] != [0x55, 0xaa] || b[82..87] != *b"FAT32" {
        return None;
    }
    let sector = n(&b, 11, 2);
    let info = at(f, sector * n(&b, 48, 2), 512)?;
    let free = n(&info, 488, 4);
    if n(&info, 0, 4) != 0x4161_5252 || free == 0xffff_ffff {
        return None;
    }
    let (all, left) = (n(&b, 32, 4) * sector, free * u64::from(b[13]) * sector);
    Some((all.checked_sub(left)?, left))
}

/// FAT and NTFS say in their first sector where on the disk they start, for
/// what starts from them. The places where that is written: the sector and
/// its copy.
pub fn start_sectors(first: &[u8], size: u64) -> Vec<u64> {
    if first.len() < 512 || first[510..512] != [0x55, 0xaa] {
        return vec![];
    }
    let sector = n(first, 11, 2);
    if first[82..87] == *b"FAT32" {
        let copy = n(first, 50, 2);
        return [Some(0), (copy > 0 && copy < 32).then_some(copy * sector)].into_iter().flatten().collect();
    }
    if first[3..11] == *b"NTFS    " && sector >= 512 {
        return vec![0, n(first, 40, 8).saturating_mul(sector).min(size - 512)];
    }
    if first[54..57] == *b"FAT" { vec![0] } else { vec![] }
}
