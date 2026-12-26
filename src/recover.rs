// Finds deleted files on a drive or disk image. The source is only ever opened for reading.
use crate::util::{human, s, R};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Write;
use std::os::unix::fs::FileExt;

pub const KINDS: [&str; 6] = ["photos", "video", "audio", "documents", "design", "archives"];
const CH: usize = 1 << 20;

/// Aligned, cached reads. Unreadable areas come back as zeros and are counted.
struct Src { f: File, size: u64, cache: HashMap<u64, Vec<u8>>, order: Vec<u64>, bad: u64 }
impl Src {
    fn chunk(&mut self, n: u64) -> &[u8] {
        if !self.cache.contains_key(&n) {
            if self.order.len() >= 24 { let o = self.order.remove(0); self.cache.remove(&o); }
            let off = n * CH as u64;
            let want = (self.size.saturating_sub(off)).min(CH as u64) as usize;
            let mut b = vec![0u8; CH];
            let al = want.div_ceil(4096) * 4096;
            let mut got = 0;
            while got < want {
                match self.f.read_at(&mut b[got..al], off + got as u64) { Ok(0) => break, Ok(k) => got += k, Err(_) => {
                    // Read this chunk in small pieces so one bad spot doesn't lose the rest.
                    let mut p = got / 4096 * 4096;
                    while p < want { if self.f.read_exact_at(&mut b[p..p + 4096], off + p as u64).is_err() { b[p..p + 4096].fill(0); self.bad += 4096; } p += 4096; }
                    break;
                } }
            }
            b.truncate(want);
            self.cache.insert(n, b);
            self.order.push(n);
        }
        &self.cache[&n]
    }
    fn read(&mut self, off: u64, len: usize) -> Vec<u8> {
        let mut o = Vec::with_capacity(len);
        let mut p = off;
        while o.len() < len && p < self.size {
            let i = (p % CH as u64) as usize;
            let c = self.chunk(p / CH as u64);
            let k = (len - o.len()).min(c.len().saturating_sub(i));
            if k == 0 { break; }
            o.extend_from_slice(&c[i..i + k]);
            p += k as u64;
        }
        o
    }
    fn at<const N: usize>(&mut self, off: u64) -> Option<[u8; N]> { self.read(off, N).try_into().ok() }
    fn be32(&mut self, o: u64) -> Option<u64> { self.at(o).map(|b| u32::from_be_bytes(b) as u64) }
    fn be64(&mut self, o: u64) -> Option<u64> { self.at(o).map(u64::from_be_bytes) }
    fn be16(&mut self, o: u64) -> Option<u64> { self.at(o).map(|b| u16::from_be_bytes(b) as u64) }
    fn le32(&mut self, o: u64) -> Option<u64> { self.at(o).map(|b| u32::from_le_bytes(b) as u64) }
    fn le16(&mut self, o: u64) -> Option<u64> { self.at(o).map(|b| u16::from_le_bytes(b) as u64) }
    /// First position of `pat` in [from, to).
    fn find(&mut self, pat: &[u8], from: u64, to: u64) -> Option<u64> {
        let (mut p, to) = (from, to.min(self.size));
        while p < to {
            let b = self.read(p, 1 << 16);
            if b.len() < pat.len() { return None; }
            if let Some(i) = b.windows(pat.len()).position(|w| w == pat) { let q = p + i as u64; return (q < to).then_some(q); }
            p += (b.len() - pat.len() + 1) as u64;
        }
        None
    }
}

type Hit = Option<(u64, &'static str, &'static str)>; // length, extension, kind

fn jpeg(r: &mut Src, o: u64) -> Hit {
    let (mut p, lim) = (o + 2, o + 150_000_000);
    let mut scan = false;
    while p < lim {
        let m: [u8; 2] = r.at(p)?;
        if m[0] != 0xFF { return None; }
        match m[1] {
            0xFF => { p += 1; continue }
            0xD9 => return (scan && p + 2 - o > 512).then_some((p + 2 - o, "jpg", "photos")),
            0x01 | 0xD0..=0xD7 => { p += 2; continue }
            0x00 | 0xD8 => return None,
            _ => {}
        }
        let l = r.be16(p + 2)?;
        if l < 2 { return None; }
        p += 2 + l;
        if m[1] == 0xDA {
            scan = true;
            loop { // compressed data runs until a real marker
                p = r.find(&[0xFF], p, lim)?;
                let [_, x]: [u8; 2] = r.at(p)?;
                if x == 0 || (0xD0..=0xD7).contains(&x) { p += 2 } else { break }
            }
        }
    }
    None
}
fn png(r: &mut Src, o: u64) -> Hit {
    let mut p = o + 8;
    for _ in 0..2_000_000 {
        let l = r.be32(p)?;
        let t: [u8; 4] = r.at(p + 4)?;
        if !t.iter().all(|c| c.is_ascii_alphabetic()) || l > 1 << 31 { return None; }
        p += 12 + l;
        if &t == b"IEND" { return (p <= r.size).then_some((p - o, "png", "photos")); }
    }
    None
}
fn gif(r: &mut Src, o: u64) -> Hit {
    let h: [u8; 13] = r.at(o)?;
    let mut p = o + 13 + if h[10] & 0x80 != 0 { 3 << ((h[10] & 7) + 1) } else { 0 };
    for _ in 0..1_000_000 {
        match r.at::<1>(p)?[0] {
            0x3B => return Some((p + 1 - o, "gif", "photos")),
            0x21 => p += 2,
            0x2C => { let f = r.at::<1>(p + 9)?[0]; p += 11 + if f & 0x80 != 0 { 3 << ((f & 7) + 1) } else { 0 } }
            _ => return None,
        }
        loop { let n = r.at::<1>(p)?[0] as u64; p += 1 + n; if n == 0 { break } }
    }
    None
}
fn pdf(r: &mut Src, o: u64) -> Hit {
    let head = r.read(o, 1024);
    let lim = o + 2_000_000_000;
    let t = String::from_utf8_lossy(&head);
    if t.contains("/Linearized") {
        if let Some(l) = t.split("/L ").nth(1).and_then(|x| x.trim_start().split(|c: char| !c.is_ascii_digit()).next()).and_then(|x| x.parse::<u64>().ok()) {
            if l > 1024 && o + l <= r.size && r.read(o + l - 32.min(l), 32).windows(5).any(|w| w == b"%%EOF") { return Some((l, "pdf", "documents")); }
        }
    }
    let mut p = o;
    loop {
        p = r.find(b"%%EOF", p, lim)? + 5;
        while let Some([c]) = r.at::<1>(p) { if c == b'\r' || c == b'\n' { p += 1 } else { break } }
        // An edited PDF continues with "12 0 obj" or "xref" after the first end marker.
        let n = r.read(p, 24);
        let more = n.starts_with(b"xref") || (n.first().is_some_and(|c| c.is_ascii_digit()) && n.windows(4).any(|w| w == b" obj"));
        if !more { return Some((p - o, "pdf", "documents")); }
    }
}
fn zip(r: &mut Src, o: u64) -> Hit {
    let lim = o + 8_000_000_000;
    let mut p = o;
    for _ in 0..200 {
        p = r.find(b"PK\x05\x06", p, lim)?;
        let (sz, off, c) = (r.le32(p + 12)?, r.le32(p + 16)?, r.le16(p + 20)?);
        if o + off + sz == p && r.at::<4>(o + off)? == *b"PK\x01\x02" {
            let dir = r.read(o + off, sz.min(400_000) as usize);
            let has = |x: &[u8]| dir.windows(x.len()).any(|w| w == x);
            let (e, k) = if has(b"word/document") { ("docx", "documents") } else if has(b"xl/workbook") { ("xlsx", "documents") } else if has(b"ppt/presentation") { ("pptx", "documents") }
                else if has(b"META-INF/container.xml") && has(b"mimetype") { ("epub", "documents") } else if has(b"designmap.xml") { ("idml", "design") }
                else if has(b"content.xml") && has(b"mimetype") { ("odt", "documents") } else { ("zip", "archives") };
            return Some((p + 22 + c - o, e, k));
        }
        p += 4;
    }
    None
}
fn mp4(r: &mut Src, o: u64) -> Hit {
    let (mut p, mut moov, mut mdat, mut meta, mut brand) = (o, false, false, false, *b"    ");
    loop {
        let (Some(mut l), Some(t)) = (r.be32(p), r.at::<4>(p + 4)) else { break };
        const OK: [&[u8; 4]; 14] = [b"ftyp", b"moov", b"mdat", b"free", b"skip", b"wide", b"meta", b"uuid", b"moof", b"mfra", b"sidx", b"styp", b"pnot", b"udta"];
        if !OK.contains(&&t) { break; }
        if l == 1 { l = r.be64(p + 8)? }
        if l < 8 || p + l > r.size { break; }
        match &t { b"ftyp" => brand = r.at(p + 8)?, b"moov" => moov = true, b"mdat" => mdat = true, b"meta" => meta = true, _ => {} }
        p += l;
    }
    let (e, k) = match &brand { b"heic" | b"heix" | b"mif1" | b"hevc" | b"msf1" => ("heic", "photos"), b"avif" => ("avif", "photos"), b"M4A " | b"M4B " => ("m4a", "audio"), b"qt  " | b"    " => ("mov", "video"), b"crx " => ("cr3", "photos"), _ => ("mp4", "video") };
    ((moov || meta) && mdat && p - o > 1000).then_some((p - o, e, k))
}
fn psd(r: &mut Src, o: u64) -> Hit {
    let h: [u8; 26] = r.at(o)?;
    let big = match h[5] { 1 => false, 2 => true, _ => return None };
    let ch = u16::from_be_bytes([h[12], h[13]]) as u64;
    let (hh, w) = (u32::from_be_bytes(h[14..18].try_into().ok()?) as u64, u32::from_be_bytes(h[18..22].try_into().ok()?) as u64);
    let depth = u16::from_be_bytes([h[22], h[23]]) as u64;
    if ch == 0 || ch > 56 || hh == 0 || w == 0 || hh > 300_000 || w > 300_000 || ![1, 8, 16, 32].contains(&depth) { return None; }
    let mut p = o + 26;
    p += 4 + r.be32(p)?;
    p += 4 + r.be32(p)?;
    p += if big { 8 + r.be64(p)? } else { 4 + r.be32(p)? };
    if p + 2 > r.size { return None; }
    let n = match r.be16(p)? {
        0 => 2 + ch * hh * (w * depth).div_ceil(8),
        1 => { let (rows, k) = (ch * hh, if big { 4 } else { 2 }); let t = r.read(p + 2, (rows * k) as usize); if t.len() as u64 != rows * k { return None }
            2 + rows * k + t.chunks(k as usize).map(|c| c.iter().fold(0u64, |a, b| a << 8 | *b as u64)).sum::<u64>() }
        _ => return None,
    };
    (p + n <= r.size).then_some((p + n - o, if big { "psb" } else { "psd" }, "design"))
}
fn indd(r: &mut Src, o: u64) -> Hit {
    // Two header pages; the newer one holds the page count.
    let mut best = (0, 0);
    for b in [o, o + 4096] {
        let h = r.read(b, 284);
        if h.len() == 284 && h[..4] == [6, 6, 0xED, 0xF5] && &h[16..20] == b"DOCU" {
            let (sq, pg) = (u64::from_le_bytes(h[264..272].try_into().ok()?), if h[24] == 2 { u32::from_be_bytes(h[280..284].try_into().ok()?) } else { u32::from_le_bytes(h[280..284].try_into().ok()?) });
            if sq >= best.0 { best = (sq, pg as u64) }
        }
    }
    let mut p = o + best.1 * 4096;
    if best.1 < 3 || p > r.size { return None; }
    // Metadata objects may follow the pages.
    while let Some(h) = r.at::<32>(p) {
        if h[..16] != [0xDE, 0x39, 0x39, 0x79, 0x51, 0x88, 0x4B, 0x6C, 0x8E, 0x63, 0xEE, 0xF8, 0xAE, 0xE0, 0xDD, 0x38] { break; }
        p += 64 + u32::from_le_bytes(h[24..28].try_into().ok()?) as u64;
    }
    (p <= r.size).then_some((p - o, "indd", "design"))
}
fn font(r: &mut Src, o: u64) -> Hit {
    let otto = &r.at::<4>(o)? == b"OTTO";
    let n = r.be16(o + 4)?;
    if !(5..=64).contains(&n) { return None; }
    let (mut end, mut seen) = (0, 0);
    for i in 0..n {
        let e = o + 12 + i * 16;
        let t: [u8; 4] = r.at(e)?;
        let (off, l) = (r.be32(e + 8)?, r.be32(e + 12)?);
        if !t.iter().all(|c| (32..127).contains(c)) || off < 12 + n * 16 || l > 100_000_000 { return None; }
        if &t == b"head" { if r.be32(o + off + 12)? != 0x5F0F3CF5 { return None; } seen += 1 }
        if &t == b"cmap" || &t == b"name" { seen += 1 }
        end = end.max(off + l.div_ceil(4) * 4);
    }
    (seen == 3 && o + end <= r.size + 3).then_some((end.min(r.size - o), if otto { "otf" } else { "ttf" }, "design"))
}
fn mp3(r: &mut Src, o: u64) -> Hit {
    let h: [u8; 10] = r.at(o)?;
    if h[3] > 4 || h[6..].iter().any(|b| *b > 127) { return None; }
    let mut p = o + 10 + h[6..].iter().fold(0u64, |a, b| a << 7 | *b as u64);
    while r.at::<1>(p)? == [0] && p < o + 20_000_000 { p += 1 }
    let mut n = 0;
    while let Some([a, b, c, _]) = r.at::<4>(p) {
        if a != 0xFF || b & 0xE0 != 0xE0 || (b >> 1) & 3 != 1 { break; }
        let (v1, bi, si) = ((b >> 3) & 3 == 3, (c >> 4) as usize, (c >> 2) as usize & 3);
        if (b >> 3) & 3 == 1 || bi == 0 || bi == 15 || si == 3 { break; }
        let br = if v1 { [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320][bi] } else { [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160][bi] };
        let sr = [44100, 48000, 32000][si] / match (b >> 3) & 3 { 3 => 1, 2 => 2, _ => 4 };
        p += (if v1 { 144000 } else { 72000 } * br / sr + (c as u64 >> 1 & 1)) as u64;
        n += 1;
    }
    if r.at::<3>(p) == Some(*b"TAG") { p += 128 }
    (n > 40 && p <= r.size).then_some((p - o, "mp3", "audio"))
}
fn riff(r: &mut Src, o: u64) -> Hit {
    let l = r.le32(o + 4)? + 8;
    if l < 44 || o + l > r.size { return None; }
    match &r.at::<4>(o + 8)? { b"WAVE" => Some((l, "wav", "audio")), b"AVI " => Some((l, "avi", "video")), b"WEBP" => Some((l, "webp", "photos")), _ => None }
}
fn aiff(r: &mut Src, o: u64) -> Hit {
    let l = r.be32(o + 4)? + 8;
    (o + l <= r.size && l > 54 && matches!(&r.at::<4>(o + 8)?, b"AIFF" | b"AIFC")).then_some((l, "aif", "audio"))
}
fn ole(r: &mut Src, o: u64) -> Hit {
    let sh = r.le16(o + 30)?;
    if sh != 9 && sh != 12 { return None; }
    let (ss, nf) = (1u64 << sh, r.le32(o + 44)?);
    if nf == 0 || nf > 109 { return None; } // over about 7 MB the table continues elsewhere
    let mut last = 0;
    for i in 0..nf {
        let sec = r.le32(o + 76 + i * 4)?;
        let t = r.read(o + (sec + 1) * ss, ss as usize);
        for (k, e) in t.chunks_exact(4).enumerate() { if e != [0xFF; 4] { last = last.max(i * ss / 4 + k as u64) } }
    }
    let len = (last + 2) * ss;
    if o + len > r.size { return None; }
    let d = r.le32(o + 48)?;
    let t = String::from_utf16_lossy(&r.read(o + (d + 1) * ss, ss as usize).chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>());
    let e = if t.contains("WordDocument") { "doc" } else if t.contains("Workbook") || t.contains("Book") { "xls" } else if t.contains("PowerPoint") { "ppt" } else { "ole" };
    Some((len, e, "documents"))
}
fn tiff(r: &mut Src, o: u64) -> Hit {
    let le = &r.at::<2>(o)? == b"II";
    let g16 = |r: &mut Src, p| if le { r.le16(p) } else { r.be16(p) };
    let g32 = |r: &mut Src, p| if le { r.le32(p) } else { r.be32(p) };
    let mut todo = vec![g32(r, o + 4)?];
    let (mut end, mut seen, mut make, mut dng, mut data) = (0, HashSet::new(), String::new(), false, false);
    while let Some(i) = todo.pop() {
        if i < 8 || !seen.insert(i) || seen.len() > 64 { continue; }
        let n = g16(r, o + i)?;
        if n == 0 || n > 500 { return None; }
        end = end.max(i + 2 + n * 12 + 4);
        let mut m: HashMap<u64, Vec<u64>> = HashMap::new();
        for k in 0..n {
            let e = o + i + 2 + k * 12;
            let (tag, ty, c, v) = (g16(r, e)?, g16(r, e + 2)?, g32(r, e + 4)?, g32(r, e + 8)?);
            let sz = match ty { 1 | 2 | 6 | 7 => 1, 3 | 8 => 2, 4 | 9 | 11 | 13 => 4, 5 | 10 | 12 => 8, _ => return None };
            let at = if c * sz <= 4 { e + 8 } else { if o + v + c * sz > r.size { return None } end = end.max(v + c * sz); o + v };
            if [273, 279, 324, 325, 513, 514, 330, 34665].contains(&tag) && c < 1_000_000 { let l = (0..c).filter_map(|x| if sz == 2 { g16(r, at + x * 2) } else { g32(r, at + x * 4) }).collect(); m.insert(tag, l); }
            if tag == 271 { make = String::from_utf8_lossy(&r.read(at, c.min(40) as usize)).to_uppercase() }
            if tag == 50706 { dng = true }
        }
        for (a, b) in [(273, 279), (324, 325), (513, 514)] { if let (Some(x), Some(y)) = (m.get(&a), m.get(&b)) { for (p, q) in x.iter().zip(y) { data = true; end = end.max(p + q) } } }
        for t in [330, 34665] { if let Some(x) = m.get(&t) { todo.extend(x) } }
        todo.push(g32(r, o + i + 2 + n * 12).unwrap_or(0));
    }
    let e = if dng { "dng" } else if r.at::<2>(o + 8) == Some(*b"CR") { "cr2" } else if make.contains("NIKON") { "nef" } else if make.contains("SONY") { "arw" } else { "tif" };
    (data && end > 200 && o + end <= r.size).then_some((end, e, "photos"))
}
fn rtf(r: &mut Src, o: u64) -> Hit {
    let (mut p, mut d, mut esc) = (o, 0i64, false);
    while p < o + 200_000_000 {
        let b = r.read(p, 1 << 16);
        if b.is_empty() { return None; }
        for (i, c) in b.iter().enumerate() {
            if esc { esc = false; continue }
            match c { b'\\' => esc = true, b'{' => d += 1, b'}' => { d -= 1; if d == 0 { return Some((p + i as u64 + 1 - o, "rtf", "documents")) } } 0 => return None, _ => {} }
        }
        p += b.len() as u64;
    }
    None
}
fn identify(r: &mut Src, o: u64, h: &[u8]) -> Hit {
    match h {
        [0xFF, 0xD8, 0xFF, ..] => jpeg(r, o),
        [0x89, b'P', b'N', b'G', 13, 10, 26, 10, ..] => png(r, o),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => gif(r, o),
        [b'%', b'P', b'D', b'F', b'-', ..] => pdf(r, o),
        [b'P', b'K', 3, 4, ..] => zip(r, o),
        [b'8', b'B', b'P', b'S', 0, ..] => psd(r, o),
        [6, 6, 0xED, 0xF5, 0xD8, 0x1D, 0x46, 0xE5, ..] => indd(r, o),
        [0, 1, 0, 0, 0, ..] | [b't', b'r', b'u', b'e', 0, ..] | [b'O', b'T', b'T', b'O', 0, ..] => font(r, o),
        [b'I', b'D', b'3', 2..=4, ..] => mp3(r, o),
        [b'R', b'I', b'F', b'F', ..] => riff(r, o),
        [b'F', b'O', b'R', b'M', ..] => aiff(r, o),
        [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1, ..] => ole(r, o),
        [b'I', b'I', 42, 0, ..] | [b'M', b'M', 0, 42, ..] => tiff(r, o),
        [b'{', b'\\', b'r', b't', b'f', ..] => rtf(r, o),
        [_, _, _, _, b'f', b't', b'y', b'p', ..] | [_, _, _, _, b'm', b'o', b'o', b'v', ..] | [_, _, _, _, b'w', b'i', b'd', b'e', ..] => mp4(r, o),
        _ => None,
    }
}

fn kind_of(ext: &str) -> &'static str {
    match ext {
        "jpg" | "jpeg" | "png" | "gif" | "heic" | "tif" | "tiff" | "webp" | "dng" | "cr2" | "cr3" | "nef" | "arw" | "raf" | "orf" | "rw2" | "bmp" => "photos",
        "mp4" | "mov" | "avi" | "mkv" | "mts" | "m4v" | "mpg" | "3gp" => "video", "mp3" | "wav" | "aif" | "aiff" | "m4a" | "flac" | "aac" => "audio",
        "psd" | "psb" | "indd" | "idml" | "ai" | "eps" | "ttf" | "otf" | "svg" | "prproj" | "aep" => "design", "zip" | "rar" | "7z" | "dmg" | "gz" | "tar" | "pkg" => "archives", _ => "documents",
    }
}

struct Out<'a> { dir: &'a str, uid: Option<u32>, n: u64, bytes: u64, kinds: HashMap<String, u64>, made: HashSet<String>, names: HashSet<String>, full: bool }
impl Out<'_> {
    fn own(&self, p: &str) { if let (Some(u), Ok(c)) = (self.uid, std::ffi::CString::new(p)) { unsafe { libc::lchown(c.as_ptr(), u, u32::MAX as libc::gid_t); } } }
    fn save(&mut self, r: &mut Src, off: u64, len: u64, sub: &str, name: &str) -> R<()> {
        let free = crate::util::disk(self.dir).0;
        if crate::util::MAC && free < len + 5_000_000_000 { self.full = true; return Ok(()); }
        let d = format!("{}/{sub}", self.dir);
        if self.made.insert(s(sub)) { let _ = std::fs::create_dir(&d); self.own(&d); }
        let clean: String = name.chars().map(|c| if c == '/' || c == ':' || c.is_control() { '_' } else { c }).collect();
        let clean = clean.trim_start_matches('.').to_string();
        let mut p = format!("{d}/{clean}");
        let mut k = 2;
        while !self.names.insert(p.to_lowercase()) { let (a, b) = clean.rsplit_once('.').unwrap_or((&clean, "")); p = format!("{d}/{a} {k}.{b}"); k += 1; }
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&p).map_err(|e| format!("Couldn't save a recovered file: {e}"))?;
        let mut q = 0;
        while q < len {
            let b = r.read(off + q, (len - q).min(CH as u64) as usize);
            if b.is_empty() { break; }
            f.write_all(&b).map_err(|e| format!("Couldn't save a recovered file: {e}"))?;
            q += b.len() as u64;
        }
        self.own(&p);
        self.n += 1; self.bytes += len; *self.kinds.entry(s(sub)).or_default() += 1;
        Ok(())
    }
}

// ---- deleted files with their names, on FAT and exFAT (memory cards, USB sticks) ----
struct Del { name: String, off: u64, len: u64 }
fn partitions(r: &mut Src) -> Vec<u64> {
    let mut v = vec![0];
    let m = r.read(0, 512);
    if m.len() == 512 && m[510..] == [0x55, 0xAA] {
        for i in 0..4 { let e = &m[446 + i * 16..]; let l = u32::from_le_bytes(e[8..12].try_into().unwrap()) as u64; if e[4] != 0 && e[4] != 0xEE && l > 0 { v.push(l * 512) } }
        if r.at::<8>(512) == Some(*b"EFI PART") { for i in 0..128 { if let Some(e) = r.at::<40>(1024 + i * 128) { if e[..16] != [0; 16] { v.push(u64::from_le_bytes(e[32..40].try_into().unwrap()).saturating_mul(512)) } } } }
    }
    v.retain(|x| *x < r.size);
    v
}
fn fat(r: &mut Src, b: u64) -> Option<Vec<Del>> {
    let h: [u8; 512] = r.at(b)?;
    let w = |i: usize| u16::from_le_bytes([h[i], h[i + 1]]) as u64;
    let d = |i: usize| u32::from_le_bytes([h[i], h[i + 1], h[i + 2], h[i + 3]]) as u64;
    if h[510..] != [0x55, 0xAA] || &h[3..11] == b"EXFAT   " { return None; }
    let (bs, sc, rs, nf, re) = (w(11), h[13] as u64, w(14), h[16] as u64, w(17));
    if ![512, 1024, 2048, 4096].contains(&bs) || sc == 0 || !sc.is_power_of_two() || rs == 0 || !(1..=2).contains(&nf) { return None; }
    let fs = if w(22) != 0 { w(22) } else { d(36) };
    let tot = if w(19) != 0 { w(19) } else { d(32) };
    let rootsz = (re * 32).div_ceil(bs);
    let dat = rs + nf * fs + rootsz;
    if fs == 0 || tot <= dat { return None; }
    let nc = (tot - dat) / sc;
    let is32 = nc >= 65525;
    if nc < 4085 { return None; }
    let cs = sc * bs;
    let cl = |c: u64| b + (dat + (c - 2) * sc) * bs;
    let next = |r: &mut Src, c: u64| if is32 { r.le32(b + rs * bs + c * 4).map(|x| x & 0x0FFF_FFFF) } else { r.le16(b + rs * bs + c * 2) };
    let ok = |c: u64| c >= 2 && c < nc + 2;
    let (mut out, mut seen) = (vec![], HashSet::new());
    // (first cluster, deleted folder?) ; cluster 0 is the fixed root of FAT16
    let mut todo = vec![(if is32 { d(44) } else { 0 }, false)];
    while let Some((c0, del)) = todo.pop() {
        if !seen.insert(c0) || seen.len() > 200_000 { continue; }
        let mut buf = vec![];
        if c0 == 0 { buf = r.read(b + (rs + nf * fs) * bs, (re * 32) as usize) } else {
            let mut c = c0;
            while ok(c) && buf.len() < 32 << 20 { buf.extend(r.read(cl(c), cs as usize)); if del { break } let n = next(r, c)?; if n == c { break } c = n; }
        }
        let mut lfn: Vec<u16> = vec![];
        for e in buf.chunks_exact(32) {
            if e[0] == 0 { break }
            if e[11] == 0x0F {
                let mut p: Vec<u16> = e[1..11].chunks(2).chain(e[14..26].chunks(2)).chain(e[28..32].chunks(2)).map(|x| u16::from_le_bytes([x[0], x[1]])).take_while(|x| *x != 0 && *x != 0xFFFF).collect();
                if e[0] != 0xE5 && e[0] & 0x40 != 0 { lfn.clear() }
                p.extend(&lfn); lfn = p; if lfn.len() > 255 { lfn.clear() }
                continue;
            }
            let long = std::mem::take(&mut lfn);
            if e[11] & 8 != 0 || e[0] == b'.' { continue }
            let (gone, c) = (e[0] == 0xE5, (if is32 { (e[20] as u64 | (e[21] as u64) << 8) << 16 } else { 0 }) | e[26] as u64 | (e[27] as u64) << 8);
            if !ok(c) { continue }
            if e[11] & 0x10 != 0 {
                if !gone && !del { todo.push((c, false)) } else if r.at::<1>(cl(c)) == Some([b'.']) && next(r, c) == Some(0) { todo.push((c, true)) }
                continue;
            }
            let len = u32::from_le_bytes(e[28..32].try_into().unwrap()) as u64;
            if (!gone && !del) || len == 0 { continue }
            // Files are assumed to be in one piece, and skipped if their space has been reused.
            let k = len.div_ceil(cs);
            if !ok(c + k - 1) || (0..k).any(|i| next(r, c + i) != Some(0)) { continue }
            let name = if !long.is_empty() { String::from_utf16_lossy(&long) } else {
                let t = |x: &[u8]| String::from_utf8_lossy(x).trim().to_string();
                let first = if gone { s("_") } else { t(&e[0..1]) };
                format!("{first}{}{}{}", t(&e[1..8]), if t(&e[8..11]).is_empty() { "" } else { "." }, t(&e[8..11]))
            };
            out.push(Del { name, off: cl(c), len });
        }
    }
    Some(out)
}
fn exfat(r: &mut Src, b: u64) -> Option<Vec<Del>> {
    let h: [u8; 512] = r.at(b)?;
    if &h[3..11] != b"EXFAT   " { return None; }
    let d = |i: usize| u32::from_le_bytes(h[i..i + 4].try_into().unwrap()) as u64;
    if !(9..=12).contains(&h[108]) || h[109] > 25 { return None; }
    let (bs, cs) = (1u64 << h[108], 1u64 << (h[108] + h[109]));
    let (fat, heap, nc, rootc) = (b + d(80) * bs, b + d(88) * bs, d(92), d(96));
    let cl = |c: u64| heap + (c - 2) * cs;
    let ok = |c: u64| c >= 2 && c < nc + 2;
    let (mut out, mut seen, mut map) = (vec![], HashSet::new(), None);
    let mut todo = vec![(rootc, 0u64, false, false)]; // cluster, length, contiguous, deleted
    while let Some((c0, len, contig, del)) = todo.pop() {
        if !ok(c0) || !seen.insert(c0) || seen.len() > 200_000 { continue; }
        let mut buf = vec![];
        if contig { buf = r.read(cl(c0), len.min(32 << 20) as usize) } else { let mut c = c0; while ok(c) && buf.len() < 32 << 20 { buf.extend(r.read(cl(c), cs as usize)); if del { break } let n = r.le32(fat + c * 4)?; if n == c { break } c = n; } }
        let e: Vec<&[u8]> = buf.chunks_exact(32).collect();
        let mut i = 0;
        while i < e.len() {
            let t = e[i][0];
            if t == 0 { break }
            if t == 0x81 && map.is_none() { map = Some(cl(u32::from_le_bytes(e[i][20..24].try_into().unwrap()) as u64)); }
            if t & 0x7F != 0x05 { i += 1; continue }
            let n = e[i][1] as usize;
            if !(2..=18).contains(&n) || i + n >= e.len() || e[i + 1][0] & 0x7F != 0x40 { i += 1; continue }
            let (gone, dir, x) = (t == 5 || del, e[i][4] & 0x10 != 0, e[i + 1]);
            let (c, l, nofat) = (u32::from_le_bytes(x[20..24].try_into().unwrap()) as u64, u64::from_le_bytes(x[24..32].try_into().unwrap()), x[1] & 2 != 0);
            let mut nm: Vec<u16> = (2..=n).filter(|k| e[i + k][0] & 0x7F == 0x41).flat_map(|k| e[i + k][2..].chunks(2).map(|y| u16::from_le_bytes([y[0], y[1]])).collect::<Vec<_>>()).collect();
            nm.truncate(x[3] as usize);
            i += n + 1;
            if !ok(c) || l == 0 { continue }
            let k = l.div_ceil(cs);
            if gone {
                let m = map?;
                if k > nc || !ok(c + k - 1) || (0..k).any(|q| { let y = c + q - 2; r.at::<1>(m + y / 8).is_none_or(|z| z[0] >> (y % 8) & 1 == 1) }) { continue }
            }
            if dir { todo.push((c, l, nofat || gone, gone)) } else if gone { out.push(Del { name: String::from_utf16_lossy(&nm), off: cl(c), len: l }) }
        }
    }
    Some(out)
}

fn open(path: &str, size: u64) -> R<Src> { Ok(Src { f: File::open(path).map_err(|e| format!("Couldn't open the drive: {e}"))?, size, cache: HashMap::new(), order: vec![], bad: 0 }) }

pub fn recover(path: &str, size: u64, out: &str, kinds: &[String], uid: Option<u32>, prog: &dyn Fn(f64, String), stop: &dyn Fn() -> bool) -> R<Value> {
    let mut r = open(path, size)?;
    let mut o = Out { dir: out, uid, n: 0, bytes: 0, kinds: HashMap::new(), made: HashSet::new(), names: HashSet::new(), full: false };
    let want = |k: &str| kinds.iter().any(|x| x == k);
    prog(0.0, s("Looking for deleted files that still have their names"));
    let mut taken = HashSet::new();
    let mut named = 0;
    for b in partitions(&mut r) {
        for d in fat(&mut r, b).or_else(|| exfat(&mut r, b)).unwrap_or_default() {
            if stop() || o.full { break; }
            let ext = d.name.rsplit_once('.').map(|x| x.1.to_lowercase()).unwrap_or_default();
            if d.name.starts_with("._") || !want(kind_of(&ext)) || !taken.insert(d.off) { continue; }
            o.save(&mut r, d.off, d.len, "With original names", &d.name)?;
            named += 1;
        }
    }
    let (mut p, t0, mut last) = (0u64, std::time::Instant::now(), std::time::Instant::now());
    while p < size && !stop() && !o.full {
        if last.elapsed().as_millis() > 700 || p == 0 {
            last = std::time::Instant::now();
            let el = t0.elapsed().as_secs_f64();
            let left = if p > 0 { (el / p as f64 * (size - p) as f64 / 60.0).ceil() } else { 0.0 };
            prog(p as f64 / size as f64, format!("Read {} of {}, found {} files{}", human(p), human(size), o.n, if el > 5.0 { format!(", about {left:.0} min left") } else { String::new() }));
        }
        // Files start on 512-byte boundaries, so only those positions need checking.
        let base = p / CH as u64;
        let i0 = (p % CH as u64) as usize;
        let hits: Vec<(u64, Vec<u8>)> = r.chunk(base).chunks(512).enumerate().skip(i0 / 512).filter(|(_, c)| c.len() >= 16 && c[..8] != [0; 8]
            && matches!(c[0], 0xFF | 0x89 | b'G' | b'%' | b'P' | b'8' | 6 | 0 | b't' | b'O' | b'I' | b'R' | b'F' | 0xD0 | b'M' | b'{')).map(|(i, c)| (base * CH as u64 + i as u64 * 512, c[..16].to_vec())).collect();
        let mut skip = (base + 1) * CH as u64;
        let mut upto = p;
        for (off, h) in hits {
            if off < upto { continue; }
            if let Some((len, ext, kind)) = identify(&mut r, off, &h) {
                if want(kind) && !taken.contains(&off) { let n = format!("{ext}-{:06}.{ext}", o.kinds.get(kind).unwrap_or(&0) + 1); o.save(&mut r, off, len, kind, &n)?; }
                upto = (off + len).div_ceil(512) * 512;
                skip = skip.max(upto);
                if stop() || o.full { break; }
            }
        }
        p = skip;
    }
    Ok(json!({"files": o.n, "named": named, "bytes": o.bytes, "kinds": o.kinds, "bad": r.bad, "folder": out, "stopped": stop(), "full": o.full}))
}

/// A complete raw copy, for drives that are failing: copy first, then recover from the copy.
pub fn image(path: &str, size: u64, out: &str, uid: u32, prog: &dyn Fn(f64, String), stop: &dyn Fn() -> bool) -> R<Value> {
    let mut r = open(path, size)?;
    let name = format!("{out}/drive.img");
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&name).map_err(|e| e.to_string())?;
    let mut last = std::time::Instant::now();
    for n in 0..size.div_ceil(CH as u64) {
        if stop() { drop(f); let _ = std::fs::remove_file(&name); return Err(s("Stopped. The unfinished copy was removed.")); }
        let c = r.chunk(n).to_vec();
        f.write_all(&c).map_err(|e| format!("Couldn't save the copy: {e}"))?;
        if last.elapsed().as_millis() > 700 { last = std::time::Instant::now(); prog(n as f64 * CH as f64 / size as f64, format!("Copied {} of {}{}", human(n * CH as u64), human(size), if r.bad > 0 { format!(", {} unreadable", human(r.bad)) } else { String::new() })); }
    }
    f.sync_all().map_err(|e| e.to_string())?;
    if let Ok(c) = std::ffi::CString::new(name.clone()) { unsafe { libc::lchown(c.as_ptr(), uid, u32::MAX as libc::gid_t); } }
    Ok(json!({"image": name, "bytes": size, "bad": r.bad, "folder": out}))
}
