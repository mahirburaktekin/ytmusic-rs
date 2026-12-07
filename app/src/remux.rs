//! Lossless remux of a fragmented (DASH) MP4 audio file into a plain,
//! "faststart" MP4: `ftyp`, `moov` with full sample tables, one `mdat`.
//!
//! YouTube serves its AAC streams as fragmented MP4 (`moov` with empty sample
//! tables, then `sidx` + `moof`/`mdat` pairs). Many players, tag editors and
//! Windows Explorer only handle the classic layout (no duration, no seeking,
//! tags not shown), so a download is rewritten once it is complete. The audio
//! samples are copied byte for byte; only the container changes. Anything
//! unexpected (more than one track, composition offsets, ...) is reported as
//! an error and the caller keeps the original file.

const CONTAINERS: &[&[u8; 4]] = &[
    b"moov", b"trak", b"mdia", b"minf", b"stbl", b"moof", b"traf", b"mvex", b"dinf", b"edts",
];

#[derive(Clone, Copy, Debug)]
struct Atom {
    kind: [u8; 4],
    /// Offset of the box header.
    start: usize,
    /// Offset of the payload (after the header).
    body: usize,
    /// Offset one past the end of the box.
    end: usize,
}

impl Atom {
    fn is(&self, k: &[u8; 4]) -> bool {
        &self.kind == k
    }
}

fn atoms(data: &[u8], from: usize, to: usize) -> Result<Vec<Atom>, String> {
    let mut out = Vec::new();
    let mut o = from;
    while o + 8 <= to {
        let size32 = u32::from_be_bytes(data[o..o + 4].try_into().unwrap()) as u64;
        let kind: [u8; 4] = data[o + 4..o + 8].try_into().unwrap();
        let (size, header) = match size32 {
            0 => ((to - o) as u64, 8),
            1 => {
                if o + 16 > to {
                    return Err("truncated box header".into());
                }
                (
                    u64::from_be_bytes(data[o + 8..o + 16].try_into().unwrap()),
                    16,
                )
            }
            s => (s, 8),
        };
        if size < header as u64 || o as u64 + size > to as u64 {
            return Err(format!(
                "bad box size for {}",
                String::from_utf8_lossy(&kind)
            ));
        }
        let end = o + size as usize;
        out.push(Atom {
            kind,
            start: o,
            body: o + header,
            end,
        });
        o = end;
    }
    Ok(out)
}

fn children(data: &[u8], a: &Atom) -> Result<Vec<Atom>, String> {
    debug_assert!(CONTAINERS.contains(&&a.kind));
    atoms(data, a.body, a.end)
}

fn find(list: &[Atom], k: &[u8; 4]) -> Option<Atom> {
    list.iter().copied().find(|a| a.is(k))
}

fn need(list: &[Atom], k: &[u8; 4]) -> Result<Atom, String> {
    find(list, k).ok_or_else(|| format!("missing {} box", String::from_utf8_lossy(k)))
}

struct Reader<'a> {
    d: &'a [u8],
    o: usize,
    end: usize,
}

impl<'a> Reader<'a> {
    fn new(d: &'a [u8], a: &Atom) -> Self {
        Reader {
            d,
            o: a.body,
            end: a.end,
        }
    }
    fn u32(&mut self) -> Result<u32, String> {
        if self.o + 4 > self.end {
            return Err("truncated box".into());
        }
        let v = u32::from_be_bytes(self.d[self.o..self.o + 4].try_into().unwrap());
        self.o += 4;
        Ok(v)
    }
    fn u64(&mut self) -> Result<u64, String> {
        Ok(((self.u32()? as u64) << 32) | self.u32()? as u64)
    }
}

/// `true` when `data` is a fragmented MP4 (has a top-level `moof`).
pub fn is_fragmented(data: &[u8]) -> bool {
    atoms(data, 0, data.len())
        .is_ok_and(|l| l.iter().any(|a| a.is(b"moof")) && l.iter().any(|a| a.is(b"moov")))
}

struct Sample {
    offset: usize,
    size: usize,
    duration: u32,
}

/// Rewrite a fragmented single-track MP4 as a plain MP4.
pub fn defragment(data: &[u8]) -> Result<Vec<u8>, String> {
    let top = atoms(data, 0, data.len())?;
    let moov = need(&top, b"moov")?;
    let moov_kids = children(data, &moov)?;
    let traks: Vec<Atom> = moov_kids
        .iter()
        .copied()
        .filter(|a| a.is(b"trak"))
        .collect();
    if traks.len() != 1 {
        return Err(format!("expected one track, found {}", traks.len()));
    }
    let trak = traks[0];
    let mvhd = need(&moov_kids, b"mvhd")?;
    let trak_kids = children(data, &trak)?;
    let tkhd = need(&trak_kids, b"tkhd")?;
    let mdia = need(&trak_kids, b"mdia")?;
    let mdia_kids = children(data, &mdia)?;
    let mdhd = need(&mdia_kids, b"mdhd")?;
    let hdlr = need(&mdia_kids, b"hdlr")?;
    let minf = need(&mdia_kids, b"minf")?;
    let minf_kids = children(data, &minf)?;
    let stbl = need(&minf_kids, b"stbl")?;
    let stsd = need(&children(data, &stbl)?, b"stsd")?;

    // trex defaults
    let (mut def_dur, mut def_size) = (0u32, 0u32);
    if let Some(mvex) = find(&moov_kids, b"mvex") {
        if let Some(trex) = find(&children(data, &mvex)?, b"trex") {
            let mut r = Reader::new(data, &trex);
            r.u32()?; // version/flags
            r.u32()?; // track id
            r.u32()?; // sample description index
            def_dur = r.u32()?;
            def_size = r.u32()?;
        }
    }

    // Collect samples, one chunk per `trun`.
    let mut samples: Vec<Sample> = Vec::new();
    let mut chunks: Vec<usize> = Vec::new(); // samples per chunk
    for moof in top.iter().filter(|a| a.is(b"moof")) {
        for traf in children(data, moof)?.iter().filter(|a| a.is(b"traf")) {
            let traf_kids = children(data, traf)?;
            let tfhd = need(&traf_kids, b"tfhd")?;
            let mut r = Reader::new(data, &tfhd);
            let flags = r.u32()? & 0x00ff_ffff;
            r.u32()?; // track id
            let mut base = moof.start as u64;
            if flags & 0x1 != 0 {
                base = r.u64()?;
            }
            if flags & 0x2 != 0 {
                r.u32()?;
            }
            let mut tdur = def_dur;
            let mut tsize = def_size;
            if flags & 0x8 != 0 {
                tdur = r.u32()?;
            }
            if flags & 0x10 != 0 {
                tsize = r.u32()?;
            }
            let mut next = base;
            for trun in traf_kids.iter().filter(|a| a.is(b"trun")) {
                let mut r = Reader::new(data, trun);
                let vf = r.u32()?;
                let tf = vf & 0x00ff_ffff;
                let count = r.u32()? as usize;
                if tf & 0x1 != 0 {
                    let off = r.u32()? as i32 as i64;
                    next = (base as i64 + off)
                        .try_into()
                        .map_err(|_| "negative data offset")?;
                }
                if tf & 0x4 != 0 {
                    r.u32()?;
                }
                if count == 0 {
                    continue;
                }
                for _ in 0..count {
                    let dur = if tf & 0x100 != 0 { r.u32()? } else { tdur };
                    let size = if tf & 0x200 != 0 { r.u32()? } else { tsize } as usize;
                    if tf & 0x400 != 0 {
                        r.u32()?;
                    }
                    if tf & 0x800 != 0 && r.u32()? != 0 {
                        return Err("composition offsets are not supported".into());
                    }
                    let offset = next as usize;
                    if offset.checked_add(size).is_none_or(|e| e > data.len()) {
                        return Err("sample outside of file".into());
                    }
                    samples.push(Sample {
                        offset,
                        size,
                        duration: dur,
                    });
                    next += size as u64;
                }
                chunks.push(count);
            }
        }
    }
    if samples.is_empty() {
        return Err("no samples".into());
    }

    let media_ts = timescale(data, &mdhd)?;
    let movie_ts = timescale(data, &mvhd)?;
    let media_dur: u64 = samples.iter().map(|s| s.duration as u64).sum();
    let movie_dur = if media_ts == 0 {
        0
    } else {
        media_dur * movie_ts as u64 / media_ts as u64
    };

    // Sample tables.
    let mut stts = Vec::new();
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for s in &samples {
        match runs.last_mut() {
            Some((n, d)) if *d == s.duration => *n += 1,
            _ => runs.push((1, s.duration)),
        }
    }
    put_u32(&mut stts, 0);
    put_u32(&mut stts, runs.len() as u32);
    for (n, d) in runs {
        put_u32(&mut stts, n);
        put_u32(&mut stts, d);
    }
    let mut stsz = Vec::new();
    put_u32(&mut stsz, 0);
    let same = samples.iter().all(|s| s.size == samples[0].size);
    if same {
        put_u32(&mut stsz, samples[0].size as u32);
        put_u32(&mut stsz, samples.len() as u32);
    } else {
        put_u32(&mut stsz, 0);
        put_u32(&mut stsz, samples.len() as u32);
        for s in &samples {
            put_u32(&mut stsz, s.size as u32);
        }
    }
    let mut stsc = Vec::new();
    let mut stsc_runs: Vec<(u32, u32)> = Vec::new();
    for (i, &n) in chunks.iter().enumerate() {
        if stsc_runs.last().map(|r| r.1) != Some(n as u32) {
            stsc_runs.push((i as u32 + 1, n as u32));
        }
    }
    put_u32(&mut stsc, 0);
    put_u32(&mut stsc, stsc_runs.len() as u32);
    for (first, n) in stsc_runs {
        put_u32(&mut stsc, first);
        put_u32(&mut stsc, n);
        put_u32(&mut stsc, 1);
    }

    let mdat_len: u64 = samples.iter().map(|s| s.size as u64).sum();
    let large_mdat = mdat_len + 8 > u32::MAX as u64;
    let mdat_header = if large_mdat { 16 } else { 8 };

    let mut ftyp = Vec::new();
    ftyp.extend_from_slice(b"M4A ");
    put_u32(&mut ftyp, 0);
    for b in [b"M4A ", b"mp42", b"isom"] {
        ftyp.extend_from_slice(b);
    }
    let ftyp = boxed(b"ftyp", &ftyp);

    // Chunk offsets relative to the start of the mdat payload.
    let mut rel = Vec::with_capacity(chunks.len());
    let mut acc = 0u64;
    let mut idx = 0usize;
    for &n in &chunks {
        rel.push(acc);
        for s in &samples[idx..idx + n] {
            acc += s.size as u64;
        }
        idx += n;
    }

    let build_moov = |base: u64| -> Vec<u8> {
        let co64 = base + mdat_len > u32::MAX as u64;
        let mut stco = Vec::new();
        put_u32(&mut stco, 0);
        put_u32(&mut stco, rel.len() as u32);
        for r in &rel {
            if co64 {
                stco.extend_from_slice(&(base + r).to_be_bytes());
            } else {
                put_u32(&mut stco, (base + r) as u32);
            }
        }
        let mut stbl_b = Vec::new();
        stbl_b.extend_from_slice(&data[stsd.start..stsd.end]);
        stbl_b.extend(boxed(b"stts", &stts));
        stbl_b.extend(boxed(b"stsc", &stsc));
        stbl_b.extend(boxed(b"stsz", &stsz));
        stbl_b.extend(boxed(if co64 { b"co64" } else { b"stco" }, &stco));
        let mut minf_b = Vec::new();
        for k in &minf_kids {
            if k.is(b"stbl") {
                minf_b.extend(boxed(b"stbl", &stbl_b));
            } else {
                minf_b.extend_from_slice(&data[k.start..k.end]);
            }
        }
        let mut mdia_b = Vec::new();
        mdia_b.extend(with_duration(data, &mdhd, media_dur));
        mdia_b.extend_from_slice(&data[hdlr.start..hdlr.end]);
        mdia_b.extend(boxed(b"minf", &minf_b));
        let mut trak_b = Vec::new();
        for k in &trak_kids {
            if k.is(b"tkhd") {
                trak_b.extend(with_duration(data, &tkhd, movie_dur));
            } else if k.is(b"mdia") {
                trak_b.extend(boxed(b"mdia", &mdia_b));
            } else if k.is(b"edts") {
                trak_b.extend_from_slice(&data[k.start..k.end]);
            }
        }
        let mut moov_b = Vec::new();
        moov_b.extend(with_duration(data, &mvhd, movie_dur));
        moov_b.extend(boxed(b"trak", &trak_b));
        boxed(b"moov", &moov_b)
    };
    let moov_len = build_moov(0).len() as u64;
    let base = ftyp.len() as u64 + moov_len + mdat_header;
    let moov_out = build_moov(base);
    debug_assert_eq!(moov_out.len() as u64, moov_len);

    let mut out = Vec::with_capacity((base + mdat_len) as usize);
    out.extend(ftyp);
    out.extend(moov_out);
    if large_mdat {
        put_u32(&mut out, 1);
        out.extend_from_slice(b"mdat");
        out.extend_from_slice(&(mdat_len + 16).to_be_bytes());
    } else {
        put_u32(&mut out, (mdat_len + 8) as u32);
        out.extend_from_slice(b"mdat");
    }
    for s in &samples {
        out.extend_from_slice(&data[s.offset..s.offset + s.size]);
    }
    Ok(out)
}

fn put_u32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_be_bytes());
}

fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(body.len() + 8);
    put_u32(&mut v, body.len() as u32 + 8);
    v.extend_from_slice(kind);
    v.extend_from_slice(body);
    v
}

/// Timescale of an `mvhd` / `mdhd` box.
fn timescale(data: &[u8], a: &Atom) -> Result<u32, String> {
    let v1 = data.get(a.body).copied() == Some(1);
    let at = a.body + if v1 { 20 } else { 12 };
    data.get(at..at + 4)
        .map(|b| u32::from_be_bytes(b.try_into().unwrap()))
        .ok_or_else(|| "truncated header box".into())
}

/// Copy of an `mvhd` / `tkhd` / `mdhd` box with its duration field replaced.
fn with_duration(data: &[u8], a: &Atom, dur: u64) -> Vec<u8> {
    let mut b = data[a.start..a.end].to_vec();
    let body = a.body - a.start;
    let v1 = b.get(body).copied() == Some(1);
    // Offset of the duration field inside the payload.
    let at = body
        + match (&a.kind, v1) {
            (b"tkhd", false) => 20,
            (b"tkhd", true) => 28,
            (_, false) => 16,
            (_, true) => 24,
        };
    if v1 {
        if let Some(s) = b.get_mut(at..at + 8) {
            s.copy_from_slice(&dur.to_be_bytes());
        }
    } else if let Some(s) = b.get_mut(at..at + 4) {
        s.copy_from_slice(&(dur.min(u32::MAX as u64) as u32).to_be_bytes());
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hand-built fragmented file: 2 fragments, 3 + 2 samples.
    fn sample_fmp4() -> (Vec<u8>, Vec<u8>) {
        let mut moov = Vec::new();
        let mut mvhd = vec![0u8; 100];
        mvhd[12..16].copy_from_slice(&1000u32.to_be_bytes());
        moov.extend(boxed(b"mvhd", &mvhd));
        let tkhd = boxed(b"tkhd", &[0u8; 84]);
        let mut mdhd = vec![0u8; 24];
        mdhd[12..16].copy_from_slice(&48000u32.to_be_bytes());
        let stsd = boxed(b"stsd", &[0, 0, 0, 0, 0, 0, 0, 0]);
        let mut stbl = stsd.clone();
        stbl.extend(boxed(b"stts", &[0u8; 8]));
        let mut minf = boxed(b"smhd", &[0u8; 8]);
        minf.extend(boxed(b"stbl", &stbl));
        let mut mdia = boxed(b"mdhd", &mdhd);
        mdia.extend(boxed(
            b"hdlr",
            b"\0\0\0\0\0\0\0\0soun\0\0\0\0\0\0\0\0\0\0\0\0\0",
        ));
        mdia.extend(boxed(b"minf", &minf));
        let mut trak = tkhd;
        trak.extend(boxed(b"mdia", &mdia));
        moov.extend(boxed(b"trak", &trak));
        let mut trex = vec![0u8; 24];
        trex[12..16].copy_from_slice(&1024u32.to_be_bytes()); // default duration
        moov.extend(boxed(b"mvex", &boxed(b"trex", &trex)));
        let mut file = boxed(b"ftyp", b"dash\0\0\0\0iso6");
        file.extend(boxed(b"moov", &moov));
        file.extend(boxed(b"sidx", &[0u8; 12]));
        let mut payload = Vec::new();
        let frags: [&[&[u8]]; 2] = [&[b"aaa", b"bbbb", b"c"], &[b"dd", b"eeeee"]];
        for frag in frags {
            // tfhd: default-base-is-moof, no optional fields
            let mut tfhd = Vec::new();
            put_u32(&mut tfhd, 0x0002_0000);
            put_u32(&mut tfhd, 1);
            // trun: data offset + per-sample size
            let mut trun = Vec::new();
            put_u32(&mut trun, 0x0000_0201);
            put_u32(&mut trun, frag.len() as u32);
            put_u32(&mut trun, 0); // patched below
            for s in frag {
                put_u32(&mut trun, s.len() as u32);
            }
            let mut traf = boxed(b"tfhd", &tfhd);
            traf.extend(boxed(b"trun", &trun));
            let mut moof_body = boxed(b"mfhd", &[0u8; 8]);
            moof_body.extend(boxed(b"traf", &traf));
            let mut moof = boxed(b"moof", &moof_body);
            let data_off = moof.len() as u32 + 8;
            let pos = moof.len() - frag.len() * 4 - 4;
            moof[pos..pos + 4].copy_from_slice(&data_off.to_be_bytes());
            let body: Vec<u8> = frag.concat();
            payload.extend_from_slice(&body);
            file.extend(moof);
            file.extend(boxed(b"mdat", &body));
        }
        (file, payload)
    }

    #[test]
    fn defragments_hand_built_file() {
        let (file, payload) = sample_fmp4();
        assert!(is_fragmented(&file));
        let out = defragment(&file).unwrap();
        assert!(!is_fragmented(&out));
        let top = atoms(&out, 0, out.len()).unwrap();
        let kinds: Vec<&[u8; 4]> = top.iter().map(|a| &a.kind).collect();
        assert_eq!(kinds, [b"ftyp", b"moov", b"mdat"]);
        let mdat = top[2];
        assert_eq!(&out[mdat.body..mdat.end], payload.as_slice());
        // stco points at the start of each fragment's samples inside mdat.
        let moov = top[1];
        let trak = need(&children(&out, &moov).unwrap(), b"trak").unwrap();
        let mdia = need(&children(&out, &trak).unwrap(), b"mdia").unwrap();
        let minf = need(&children(&out, &mdia).unwrap(), b"minf").unwrap();
        let stbl = need(&children(&out, &minf).unwrap(), b"stbl").unwrap();
        let kids = children(&out, &stbl).unwrap();
        let stco = need(&kids, b"stco").unwrap();
        let mut r = Reader::new(&out, &stco);
        r.u32().unwrap();
        assert_eq!(r.u32().unwrap(), 2);
        assert_eq!(r.u32().unwrap() as usize, mdat.body);
        assert_eq!(r.u32().unwrap() as usize, mdat.body + 8);
        let stsz = need(&kids, b"stsz").unwrap();
        let mut r = Reader::new(&out, &stsz);
        r.u32().unwrap();
        assert_eq!(r.u32().unwrap(), 0);
        assert_eq!(r.u32().unwrap(), 5);
        let sizes: Vec<u32> = (0..5).map(|_| r.u32().unwrap()).collect();
        assert_eq!(sizes, [3, 4, 1, 2, 5]);
        // 5 samples x 1024 at 48 kHz in mdhd, scaled to 1000 in mvhd.
        let mdhd = need(&children(&out, &mdia).unwrap(), b"mdhd").unwrap();
        assert_eq!(
            &out[mdhd.body + 16..mdhd.body + 20],
            &(5 * 1024u32).to_be_bytes()
        );
        let mvhd = need(&children(&out, &moov).unwrap(), b"mvhd").unwrap();
        assert_eq!(
            &out[mvhd.body + 16..mvhd.body + 20],
            &(5 * 1024 * 1000 / 48000u32).to_be_bytes()
        );
        assert!(find(&children(&out, &moov).unwrap(), b"mvex").is_none());
    }

    #[test]
    fn rejects_plain_and_garbage_input() {
        assert!(!is_fragmented(b"not an mp4 file"));
        assert!(defragment(b"\0\0\0\x08free").is_err());
        let (mut file, _) = sample_fmp4();
        file.truncate(file.len() - 3);
        assert!(defragment(&file).is_err());
    }
}
