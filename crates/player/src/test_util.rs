//! Test helpers: in-memory WAV generation.

/// 16-bit PCM WAV with `frames` frames; `f(i)` gives the sample of frame `i`
/// (same on every channel).
pub fn wav(rate: u32, channels: u16, frames: u32, f: impl Fn(u32) -> f32) -> Vec<u8> {
    let data_len = frames * channels as u32 * 2;
    let mut v = Vec::with_capacity(44 + data_len as usize);
    v.extend_from_slice(b"RIFF");
    v.extend_from_slice(&(36 + data_len).to_le_bytes());
    v.extend_from_slice(b"WAVEfmt ");
    v.extend_from_slice(&16u32.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&channels.to_le_bytes());
    v.extend_from_slice(&rate.to_le_bytes());
    v.extend_from_slice(&(rate * channels as u32 * 2).to_le_bytes());
    v.extend_from_slice(&(channels * 2).to_le_bytes());
    v.extend_from_slice(&16u16.to_le_bytes());
    v.extend_from_slice(b"data");
    v.extend_from_slice(&data_len.to_le_bytes());
    for i in 0..frames {
        let s = (f(i).clamp(-1.0, 1.0) * 32767.0) as i16;
        for _ in 0..channels {
            v.extend_from_slice(&s.to_le_bytes());
        }
    }
    v
}

pub fn fixture(name: &str) -> Vec<u8> {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name);
    std::fs::read(p).unwrap()
}

fn mp4_box(fourcc: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let size = (8 + payload.len()) as u32;
    let mut out = Vec::with_capacity(size as usize);
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(fourcc);
    out.extend_from_slice(payload);
    out
}

fn find_child_box<'a>(data: &'a [u8], target: &[u8; 4]) -> &'a [u8] {
    let mut pos = 0;
    while pos + 8 <= data.len() {
        let size = u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
        assert!(size >= 8 && pos + size <= data.len());
        if &data[pos + 4..pos + 8] == target {
            return &data[pos..pos + size];
        }
        pos += size;
    }
    panic!("box {:?} not found", std::str::from_utf8(target));
}

/// Build a valid YouTube-style multi-fragment DASH fMP4
/// (`[ftyp][moov+mvex][sidx][moof_1][mdat_1]...[moof_N][mdat_N]`)
/// reusing the real AAC codec config and frames from `tone_faststart.m4a`.
pub fn dash_fmp4(fragments: usize, reps_per_frag: usize) -> Vec<u8> {
    let src = fixture("tone_faststart.m4a");
    let ftyp = find_child_box(&src, b"ftyp");
    let moov = find_child_box(&src, b"moov");
    let mdat = find_child_box(&src, b"mdat");

    let mvhd = find_child_box(&moov[8..], b"mvhd");
    let trak = find_child_box(&moov[8..], b"trak");
    let tkhd = find_child_box(&trak[8..], b"tkhd");
    let mdia = find_child_box(&trak[8..], b"mdia");
    let mdhd_orig = find_child_box(&mdia[8..], b"mdhd");
    let hdlr = find_child_box(&mdia[8..], b"hdlr");
    let minf = find_child_box(&mdia[8..], b"minf");
    let smhd = find_child_box(&minf[8..], b"smhd");
    let dinf = find_child_box(&minf[8..], b"dinf");
    let stbl = find_child_box(&minf[8..], b"stbl");
    let stsd = find_child_box(&stbl[8..], b"stsd");
    let stsz = find_child_box(&stbl[8..], b"stsz");

    // Extract per-sample sizes from stsz and raw AAC payload from mdat.
    let sample_count = u32::from_be_bytes(stsz[16..20].try_into().unwrap()) as usize;
    let base_sizes: Vec<u32> = (0..sample_count)
        .map(|i| u32::from_be_bytes(stsz[20 + i * 4..24 + i * 4].try_into().unwrap()))
        .collect();
    let base_aac = &mdat[8..];
    assert_eq!(base_sizes.iter().map(|&s| s as usize).sum::<usize>(), base_aac.len());

    let samples_per_frag = sample_count * reps_per_frag;
    let frag_dur_ticks = (samples_per_frag as u32) * 1024;
    let total_dur_ticks = frag_dur_ticks * (fragments as u32);

    // Patch mdhd duration so container duration matches total_dur_ticks.
    let mut mdhd = mdhd_orig.to_vec();
    mdhd[24..28].copy_from_slice(&total_dur_ticks.to_be_bytes());

    // Empty sample tables inside stbl (all samples live in moof/mdat fragments).
    let empty_full_table = |fourcc: &[u8; 4]| mp4_box(fourcc, &[0u8; 8]);
    let empty_stsz = mp4_box(b"stsz", &[0u8; 12]);
    let mut new_stbl_payload = Vec::new();
    new_stbl_payload.extend_from_slice(stsd);
    new_stbl_payload.extend_from_slice(&empty_full_table(b"stts"));
    new_stbl_payload.extend_from_slice(&empty_full_table(b"stsc"));
    new_stbl_payload.extend_from_slice(&empty_stsz);
    new_stbl_payload.extend_from_slice(&empty_full_table(b"stco"));
    let new_stbl = mp4_box(b"stbl", &new_stbl_payload);

    let mut new_minf_payload = Vec::new();
    new_minf_payload.extend_from_slice(smhd);
    new_minf_payload.extend_from_slice(dinf);
    new_minf_payload.extend_from_slice(&new_stbl);
    let new_minf = mp4_box(b"minf", &new_minf_payload);

    let mut new_mdia_payload = Vec::new();
    new_mdia_payload.extend_from_slice(&mdhd);
    new_mdia_payload.extend_from_slice(hdlr);
    new_mdia_payload.extend_from_slice(&new_minf);
    let new_mdia = mp4_box(b"mdia", &new_mdia_payload);

    let mut new_trak_payload = Vec::new();
    new_trak_payload.extend_from_slice(tkhd);
    new_trak_payload.extend_from_slice(&new_mdia);
    let new_trak = mp4_box(b"trak", &new_trak_payload);

    // mvex -> trex (track_id = 1, default_sample_desc_idx = 1, default_sample_duration = 1024)
    let mut trex_payload = Vec::with_capacity(24);
    trex_payload.extend_from_slice(&0u32.to_be_bytes()); // version + flags
    trex_payload.extend_from_slice(&1u32.to_be_bytes()); // track_id
    trex_payload.extend_from_slice(&1u32.to_be_bytes()); // default_sample_desc_idx
    trex_payload.extend_from_slice(&1024u32.to_be_bytes()); // default_sample_duration
    trex_payload.extend_from_slice(&0u32.to_be_bytes()); // default_sample_size
    trex_payload.extend_from_slice(&0u32.to_be_bytes()); // default_sample_flags
    let mvex = mp4_box(b"mvex", &mp4_box(b"trex", &trex_payload));

    let mut new_moov_payload = Vec::new();
    new_moov_payload.extend_from_slice(mvhd);
    new_moov_payload.extend_from_slice(&new_trak);
    new_moov_payload.extend_from_slice(&mvex);
    let new_moov = mp4_box(b"moov", &new_moov_payload);

    // Pre-build one fragment's sample sizes and AAC payload.
    let mut frag_sizes = Vec::with_capacity(samples_per_frag);
    let mut frag_aac = Vec::with_capacity(base_aac.len() * reps_per_frag);
    for _ in 0..reps_per_frag {
        frag_sizes.extend_from_slice(&base_sizes);
        frag_aac.extend_from_slice(base_aac);
    }

    // Build all (moof + mdat) fragments first so we know their exact sizes for sidx.
    let mut frag_blobs = Vec::with_capacity(fragments);
    for seq in 1..=(fragments as u32) {
        let mut mfhd_payload = Vec::with_capacity(8);
        mfhd_payload.extend_from_slice(&0u32.to_be_bytes()); // version + flags
        mfhd_payload.extend_from_slice(&seq.to_be_bytes());
        let mfhd = mp4_box(b"mfhd", &mfhd_payload);

        // tfhd: flags = 0x02_0000 (default-base-is-moof)
        let mut tfhd_payload = Vec::with_capacity(8);
        tfhd_payload.extend_from_slice(&0x0002_0000u32.to_be_bytes());
        tfhd_payload.extend_from_slice(&1u32.to_be_bytes()); // track_id
        let tfhd = mp4_box(b"tfhd", &tfhd_payload);

        // trun: flags = 0x000201 (data-offset-present | sample-size-present)
        let trun_payload_len = 4 + 4 + 4 + frag_sizes.len() * 4;
        let trun_box_len = 8 + trun_payload_len;
        let traf_box_len = 8 + tfhd.len() + trun_box_len;
        let moof_box_len = 8 + mfhd.len() + traf_box_len;
        let data_offset = (moof_box_len + 8) as i32; // start of mdat payload

        let mut trun_payload = Vec::with_capacity(trun_payload_len);
        trun_payload.extend_from_slice(&0x0000_0201u32.to_be_bytes());
        trun_payload.extend_from_slice(&(frag_sizes.len() as u32).to_be_bytes());
        trun_payload.extend_from_slice(&data_offset.to_be_bytes());
        for &sz in &frag_sizes {
            trun_payload.extend_from_slice(&sz.to_be_bytes());
        }
        let trun = mp4_box(b"trun", &trun_payload);

        let mut traf_payload = Vec::with_capacity(tfhd.len() + trun.len());
        traf_payload.extend_from_slice(&tfhd);
        traf_payload.extend_from_slice(&trun);
        let traf = mp4_box(b"traf", &traf_payload);

        let mut moof_payload = Vec::with_capacity(mfhd.len() + traf.len());
        moof_payload.extend_from_slice(&mfhd);
        moof_payload.extend_from_slice(&traf);
        let moof = mp4_box(b"moof", &moof_payload);
        assert_eq!(moof.len(), moof_box_len);

        let frag_mdat = mp4_box(b"mdat", &frag_aac);
        let mut blob = Vec::with_capacity(moof.len() + frag_mdat.len());
        blob.extend_from_slice(&moof);
        blob.extend_from_slice(&frag_mdat);
        frag_blobs.push(blob);
    }

    // sidx (version 0) indexing all fragments
    let mut sidx_payload = Vec::with_capacity(24 + fragments * 12);
    sidx_payload.extend_from_slice(&0u32.to_be_bytes()); // version 0 + flags
    sidx_payload.extend_from_slice(&1u32.to_be_bytes()); // reference_id
    sidx_payload.extend_from_slice(&44100u32.to_be_bytes()); // timescale
    sidx_payload.extend_from_slice(&0u32.to_be_bytes()); // earliest_pts
    sidx_payload.extend_from_slice(&0u32.to_be_bytes()); // first_offset
    sidx_payload.extend_from_slice(&0u16.to_be_bytes()); // reserved
    sidx_payload.extend_from_slice(&(fragments as u16).to_be_bytes()); // reference_count
    for blob in &frag_blobs {
        sidx_payload.extend_from_slice(&(blob.len() as u32).to_be_bytes()); // media ref + size
        sidx_payload.extend_from_slice(&frag_dur_ticks.to_be_bytes()); // subsegment_duration
        sidx_payload.extend_from_slice(&0x9000_0000u32.to_be_bytes()); // SAP
    }
    let sidx = mp4_box(b"sidx", &sidx_payload);

    let mut out = Vec::new();
    out.extend_from_slice(ftyp);
    out.extend_from_slice(&new_moov);
    out.extend_from_slice(&sidx);
    for blob in frag_blobs {
        out.extend_from_slice(&blob);
    }
    out
}
