//! G4: texture readback strips the GPU's 256-byte row padding.
mod common;
use common::*;
use wj_gpu::backend::{padded_bytes_per_row, PaddedImage, COPY_BYTES_PER_ROW_ALIGNMENT};
use wj_gpu::readback::strip_row_padding;

#[test]
fn padded_row_arithmetic() {
    assert_eq!(padded_bytes_per_row(64, 4), 256);
    assert_eq!(padded_bytes_per_row(65, 4), 512);
    assert_eq!(padded_bytes_per_row(1, 4), COPY_BYTES_PER_ROW_ALIGNMENT);
    assert_eq!(padded_bytes_per_row(16, 16), 256);
}

#[test]
fn width_65_rgba8_round_trips_tight() {
    let (w, h) = (65u32, 7u32);
    let mut d = device();
    let t = d.create_texture(w, h, 1, "rgba8unorm", false).unwrap();
    let want: Vec<u8> = (0..(w * h * 4)).map(|i| (i % 251) as u8).collect();
    d.write_texture(t, 0, &want).unwrap();
    let got = d.read_texture(t, 0).unwrap();
    assert_eq!(got.len(), (w * h * 4) as usize, "tight length, no padding");
    assert_eq!(got, want);
}

#[test]
fn small_widths_and_other_formats_round_trip() {
    let mut d = device();
    for (fmt, bpt) in [("r32uint", 4u32), ("rgba32float", 16), ("depth32float", 4)] {
        let (w, h) = (3u32, 5u32);
        let t = d.create_texture(w, h, 1, fmt, false).unwrap();
        let want: Vec<u8> = (0..(w * h * bpt)).map(|i| (i * 7 % 256) as u8).collect();
        d.write_texture(t, 0, &want).unwrap();
        assert_eq!(d.read_texture(t, 0).unwrap(), want, "{}", fmt);
    }
}

#[test]
fn mip_levels_read_back_at_their_own_size() {
    let mut d = device();
    let t = d.create_texture(8, 8, 3, "rgba8unorm", false).unwrap();
    d.write_texture(t, 1, &vec![9u8; 4 * 4 * 4]).unwrap();
    assert_eq!(d.read_texture(t, 1).unwrap(), vec![9u8; 64]);
    assert_eq!(d.read_texture(t, 2).unwrap().len(), 2 * 2 * 4);
}

#[test]
fn strip_rejects_short_data_and_small_stride() {
    let short = PaddedImage { data: vec![0; 100], bytes_per_row: 256, width: 4, height: 2 };
    assert!(strip_row_padding(&short, 4).unwrap_err().contains("expected"));
    let narrow = PaddedImage { data: vec![0; 64], bytes_per_row: 8, width: 4, height: 2 };
    assert!(strip_row_padding(&narrow, 4).unwrap_err().contains("smaller"));
}

#[test]
fn padding_is_not_leaked_into_the_result() {
    // The fake fills padding with 0xEE; a reader that forgot to strip would return it.
    let mut d = device();
    let t = d.create_texture(65, 2, 1, "rgba8unorm", false).unwrap();
    d.write_texture(t, 0, &vec![1u8; 65 * 2 * 4]).unwrap();
    assert!(d.read_texture(t, 0).unwrap().iter().all(|b| *b == 1));
}
