//! Zero-dependency pure-Rust ISOBMFF `sidx` (Segment Index Box, ISO/IEC 14496-12) parser.

/// Single media subsegment byte range and presentation timing entry parsed from `sidx`.
#[derive(Debug, Clone, PartialEq)]
pub struct SegmentEntry {
    /// Inclusive starting byte offset in the `.m4s` resource.
    pub start_byte: u64,
    /// Inclusive ending byte offset in the `.m4s` resource.
    pub end_byte: u64,
    /// Subsegment start timestamp in seconds.
    pub start_secs: f64,
    /// Subsegment duration in seconds.
    pub duration_secs: f64,
}

/// Parses an inclusive HTTP byte range string such as `"0-999"`.
pub fn parse_byte_range(spec: &str) -> Result<(u64, u64), String> {
    let trimmed = spec.trim();
    let (start_str, end_str) = trimmed
        .split_once('-')
        .ok_or_else(|| format!("invalid byte range '{spec}'"))?;
    if end_str.contains('-') {
        return Err(format!("invalid byte range '{spec}'"));
    }
    let start = start_str
        .trim()
        .parse::<u64>()
        .map_err(|_| format!("invalid range start in '{spec}'"))?;
    let end = end_str
        .trim()
        .parse::<u64>()
        .map_err(|_| format!("invalid range end in '{spec}'"))?;
    if end < start {
        return Err(format!("byte range end < start in '{spec}'"));
    }
    Ok((start, end))
}

fn read_u16_be(data: &[u8], offset: usize) -> Result<u16, String> {
    let bytes: [u8; 2] = data
        .get(offset..offset + 2)
        .ok_or_else(|| "truncated sidx u16".to_string())?
        .try_into()
        .map_err(|_| "truncated sidx u16".to_string())?;
    Ok(u16::from_be_bytes(bytes))
}

fn read_u32_be(data: &[u8], offset: usize) -> Result<u32, String> {
    let bytes: [u8; 4] = data
        .get(offset..offset + 4)
        .ok_or_else(|| "truncated sidx u32".to_string())?
        .try_into()
        .map_err(|_| "truncated sidx u32".to_string())?;
    Ok(u32::from_be_bytes(bytes))
}

fn read_u64_be(data: &[u8], offset: usize) -> Result<u64, String> {
    let bytes: [u8; 8] = data
        .get(offset..offset + 8)
        .ok_or_else(|| "truncated sidx u64".to_string())?
        .try_into()
        .map_err(|_| "truncated sidx u64".to_string())?;
    Ok(u64::from_be_bytes(bytes))
}

/// Parses an ISO/IEC 14496-12 `sidx` box (version 0 or 1) from `data`.
///
/// `file_base_offset` is the byte offset of `data[0]` inside the full `.m4s` file
/// (i.e., the start of the fetched `index_range`). Preceding boxes such as `styp`
/// are skipped safely.
pub fn parse_sidx(data: &[u8], file_base_offset: u64) -> Result<Vec<SegmentEntry>, String> {
    let mut box_offset = 0usize;
    let (sidx_payload_start, sidx_end) = loop {
        if box_offset + 8 > data.len() {
            return Err("sidx box not found".to_string());
        }
        let size32 = read_u32_be(data, box_offset)?;
        let box_type = &data[box_offset + 4..box_offset + 8];
        let (box_size, header_len) = match size32 {
            0 => (data.len() - box_offset, 8usize),
            1 => {
                let large = read_u64_be(data, box_offset + 8)?;
                let sz = usize::try_from(large)
                    .map_err(|_| "sidx largesize overflows usize".to_string())?;
                (sz, 16usize)
            }
            n => (n as usize, 8usize),
        };
        if box_size < header_len {
            return Err("invalid ISOBMFF box size".to_string());
        }
        let box_end = box_offset
            .checked_add(box_size)
            .ok_or_else(|| "ISOBMFF box size overflow".to_string())?;
        if box_end > data.len() {
            return Err("truncated ISOBMFF box".to_string());
        }
        if box_type == b"sidx" {
            break (box_offset + header_len, box_end);
        }
        box_offset = box_end;
    };

    let mut pos = sidx_payload_start;
    let version = *data
        .get(pos)
        .ok_or_else(|| "truncated sidx version".to_string())?;
    pos += 4; // version (1 byte) + flags (3 bytes)

    // Skip reference_ID (4 bytes).
    pos += 4;
    let timescale = read_u32_be(data, pos)?;
    if timescale == 0 {
        return Err("sidx timescale is zero".to_string());
    }
    pos += 4;

    let (earliest_presentation_time, first_offset) = match version {
        0 => {
            let ept = u64::from(read_u32_be(data, pos)?);
            let fo = u64::from(read_u32_be(data, pos + 4)?);
            pos += 8;
            (ept, fo)
        }
        1 => {
            let ept = read_u64_be(data, pos)?;
            let fo = read_u64_be(data, pos + 8)?;
            pos += 16;
            (ept, fo)
        }
        other => return Err(format!("unsupported sidx version {other}")),
    };

    // Skip reserved (2 bytes).
    pos += 2;
    let reference_count = usize::from(read_u16_be(data, pos)?);
    pos += 2;

    let needed = reference_count
        .checked_mul(12)
        .ok_or_else(|| "sidx reference count overflow".to_string())?;
    let table_end = pos
        .checked_add(needed)
        .ok_or_else(|| "sidx table end overflow".to_string())?;
    if table_end > sidx_end {
        return Err("truncated sidx reference table".to_string());
    }

    let mut byte_cursor = file_base_offset
        .checked_add(sidx_end as u64)
        .and_then(|v| v.checked_add(first_offset))
        .ok_or_else(|| "sidx initial byte offset overflow".to_string())?;
    let mut time_cursor = earliest_presentation_time;
    let ts_f64 = f64::from(timescale);

    let mut entries = Vec::with_capacity(reference_count);
    for _ in 0..reference_count {
        let word0 = read_u32_be(data, pos)?;
        let subsegment_duration = read_u32_be(data, pos + 4)?;
        // word2 (SAP flags) is unused for flat single-level sidx.
        pos += 12;

        let ref_type = (word0 >> 31) & 1;
        if ref_type != 0 {
            return Err("unsupported nested sidx reference".to_string());
        }
        let ref_size = u64::from(word0 & 0x7fff_ffff);
        if ref_size == 0 {
            return Err("zero-length sidx segment".to_string());
        }
        let end_byte = byte_cursor
            .checked_add(ref_size)
            .and_then(|v| v.checked_sub(1))
            .ok_or_else(|| "sidx segment byte range overflow".to_string())?;
        let start_secs = time_cursor as f64 / ts_f64;
        let duration_secs = f64::from(subsegment_duration) / ts_f64;
        entries.push(SegmentEntry {
            start_byte: byte_cursor,
            end_byte,
            start_secs,
            duration_secs,
        });
        byte_cursor = end_byte
            .checked_add(1)
            .ok_or_else(|| "sidx byte cursor overflow".to_string())?;
        time_cursor = time_cursor
            .checked_add(u64::from(subsegment_duration))
            .ok_or_else(|| "sidx time cursor overflow".to_string())?;
    }

    if entries.is_empty() {
        return Err("sidx contains no segment entries".to_string());
    }
    Ok(entries)
}

/// Binary-searches `segments` for the entry covering `time_secs`.
/// Clamps to `0` for negative/NaN inputs and to the last entry past EOF.
pub fn find_segment_index(segments: &[SegmentEntry], time_secs: f64) -> usize {
    if segments.is_empty() {
        return 0;
    }
    let t = if time_secs.is_finite() && time_secs > 0.0 {
        time_secs
    } else {
        0.0
    };
    let idx = segments.partition_point(|seg| seg.start_secs + seg.duration_secs <= t);
    idx.min(segments.len() - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_sidx_v0(
        timescale: u32,
        ept: u32,
        first_offset: u32,
        entries: &[(u8, u32, u32)],
    ) -> Vec<u8> {
        let size = (32 + entries.len() * 12) as u32;
        let mut out = Vec::with_capacity(size as usize);
        out.extend_from_slice(&size.to_be_bytes());
        out.extend_from_slice(b"sidx");
        out.extend_from_slice(&[0u8, 0, 0, 0]); // version 0 + flags
        out.extend_from_slice(&1u32.to_be_bytes()); // reference_ID
        out.extend_from_slice(&timescale.to_be_bytes());
        out.extend_from_slice(&ept.to_be_bytes());
        out.extend_from_slice(&first_offset.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes()); // reserved
        out.extend_from_slice(&(entries.len() as u16).to_be_bytes());
        for &(ref_type, ref_size, dur) in entries {
            let word0 = (u32::from(ref_type & 1) << 31) | (ref_size & 0x7fff_ffff);
            out.extend_from_slice(&word0.to_be_bytes());
            out.extend_from_slice(&dur.to_be_bytes());
            out.extend_from_slice(&0x9000_0000u32.to_be_bytes()); // SAP
        }
        out
    }

    fn build_sidx_v1(
        timescale: u32,
        ept: u64,
        first_offset: u64,
        entries: &[(u8, u32, u32)],
    ) -> Vec<u8> {
        let size = (40 + entries.len() * 12) as u32;
        let mut out = Vec::with_capacity(size as usize);
        out.extend_from_slice(&size.to_be_bytes());
        out.extend_from_slice(b"sidx");
        out.extend_from_slice(&[1u8, 0, 0, 0]); // version 1 + flags
        out.extend_from_slice(&1u32.to_be_bytes());
        out.extend_from_slice(&timescale.to_be_bytes());
        out.extend_from_slice(&ept.to_be_bytes());
        out.extend_from_slice(&first_offset.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_be_bytes());
        for &(ref_type, ref_size, dur) in entries {
            let word0 = (u32::from(ref_type & 1) << 31) | (ref_size & 0x7fff_ffff);
            out.extend_from_slice(&word0.to_be_bytes());
            out.extend_from_slice(&dur.to_be_bytes());
            out.extend_from_slice(&0x9000_0000u32.to_be_bytes());
        }
        out
    }

    #[test]
    fn parse_byte_range_valid_and_invalid() {
        assert_eq!(parse_byte_range("0-999").unwrap(), (0, 999));
        assert_eq!(parse_byte_range(" 1000 - 2048 ").unwrap(), (1000, 2048));
        assert!(parse_byte_range("500-499").is_err());
        assert!(parse_byte_range("100").is_err());
        assert!(parse_byte_range("1-2-3").is_err());
        assert!(parse_byte_range("abc-def").is_err());
    }

    #[test]
    fn parse_sidx_version_0() {
        let buf = build_sidx_v0(
            1000,
            0,
            16,
            &[(0, 10_000, 5_000), (0, 12_000, 4_500)],
        );
        let segs = parse_sidx(&buf, 900).expect("valid v0 sidx");
        assert_eq!(segs.len(), 2);
        let first_start = 900 + buf.len() as u64 + 16;
        assert_eq!(segs[0].start_byte, first_start);
        assert_eq!(segs[0].end_byte, first_start + 9_999);
        assert!((segs[0].start_secs - 0.0).abs() < 1e-6);
        assert!((segs[0].duration_secs - 5.0).abs() < 1e-6);

        assert_eq!(segs[1].start_byte, first_start + 10_000);
        assert_eq!(segs[1].end_byte, first_start + 21_999);
        assert!((segs[1].start_secs - 5.0).abs() < 1e-6);
        assert!((segs[1].duration_secs - 4.5).abs() < 1e-6);
    }

    #[test]
    fn parse_sidx_version_1_64bit_offsets() {
        let large_offset: u64 = (1u64 << 33) + 128;
        let buf = build_sidx_v1(
            90_000,
            90_000,
            large_offset,
            &[(0, 4096, 180_000), (0, 8192, 90_000)],
        );
        let segs = parse_sidx(&buf, 1024).expect("valid v1 sidx");
        assert_eq!(segs.len(), 2);
        let expected_start = 1024 + buf.len() as u64 + large_offset;
        assert_eq!(segs[0].start_byte, expected_start);
        assert_eq!(segs[0].end_byte, expected_start + 4095);
        assert!((segs[0].start_secs - 1.0).abs() < 1e-6);
        assert!((segs[0].duration_secs - 2.0).abs() < 1e-6);
        assert_eq!(segs[1].start_byte, expected_start + 4096);
        assert!((segs[1].start_secs - 3.0).abs() < 1e-6);
        assert!((segs[1].duration_secs - 1.0).abs() < 1e-6);
    }

    #[test]
    fn parse_sidx_skips_preceding_styp_and_handles_largesize() {
        let mut buf = Vec::new();
        // Preceding 12-byte styp box.
        buf.extend_from_slice(&12u32.to_be_bytes());
        buf.extend_from_slice(b"styp");
        buf.extend_from_slice(b"msdh");

        let mut sidx = build_sidx_v0(1000, 0, 0, &[(0, 500, 1000)]);
        // Rewrite sidx box header to use 64-bit largesize (size == 1).
        let payload = sidx.split_off(8);
        let large_size = (16 + payload.len()) as u64;
        buf.extend_from_slice(&1u32.to_be_bytes());
        buf.extend_from_slice(b"sidx");
        buf.extend_from_slice(&large_size.to_be_bytes());
        buf.extend_from_slice(&payload);

        let segs = parse_sidx(&buf, 500).expect("sidx after styp");
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].start_byte, 500 + buf.len() as u64);
        assert_eq!(segs[0].end_byte, 500 + buf.len() as u64 + 499);
    }

    #[test]
    fn parse_sidx_rejects_malformed_inputs() {
        assert!(parse_sidx(&[], 0).is_err());
        assert!(parse_sidx(&[0, 0, 0, 4, b's', b'i', b'd', b'x'], 0).is_err());
        assert!(parse_sidx(&build_sidx_v0(0, 0, 0, &[(0, 100, 100)]), 0).is_err());
        assert!(parse_sidx(&build_sidx_v0(1000, 0, 0, &[(1, 100, 100)]), 0).is_err());
        assert!(parse_sidx(&build_sidx_v0(1000, 0, 0, &[(0, 0, 100)]), 0).is_err());
        assert!(parse_sidx(&build_sidx_v0(1000, 0, 0, &[]), 0).is_err());

        let mut truncated = build_sidx_v0(1000, 0, 0, &[(0, 100, 100)]);
        truncated.pop();
        assert!(parse_sidx(&truncated, 0).is_err());

        let mut bad_ver = build_sidx_v0(1000, 0, 0, &[(0, 100, 100)]);
        bad_ver[8] = 2;
        assert!(parse_sidx(&bad_ver, 0).is_err());
    }

    #[test]
    fn find_segment_index_boundaries() {
        let segs = vec![
            SegmentEntry {
                start_byte: 0,
                end_byte: 99,
                start_secs: 0.0,
                duration_secs: 5.0,
            },
            SegmentEntry {
                start_byte: 100,
                end_byte: 199,
                start_secs: 5.0,
                duration_secs: 5.0,
            },
            SegmentEntry {
                start_byte: 200,
                end_byte: 299,
                start_secs: 10.0,
                duration_secs: 5.0,
            },
        ];
        assert_eq!(find_segment_index(&segs, -5.0), 0);
        assert_eq!(find_segment_index(&segs, f64::NAN), 0);
        assert_eq!(find_segment_index(&segs, 0.0), 0);
        assert_eq!(find_segment_index(&segs, 4.99), 0);
        assert_eq!(find_segment_index(&segs, 5.0), 1);
        assert_eq!(find_segment_index(&segs, 12.3), 2);
        assert_eq!(find_segment_index(&segs, 999.0), 2);
        assert_eq!(find_segment_index(&[], 3.0), 0);
    }
}
