//! Texture readback: the GPU copies rows padded to 256 bytes; the caller gets tight rows (gate G4).

use crate::backend::PaddedImage;

/// Remove the per-row padding. `bytes_per_texel` is the format's texel size. Every size is checked:
/// a hostile width or height is an `Err`, never a wrapped length or a slice panic.
pub fn strip_row_padding(img: &PaddedImage, bytes_per_texel: u32) -> Result<Vec<u8>, String> {
    let tight = img
        .width
        .checked_mul(bytes_per_texel)
        .ok_or_else(|| format!("a row of {} texels of {} bytes overflows u32", img.width, bytes_per_texel))? as usize;
    let stride = img.bytes_per_row as usize;
    let rows = img.height as usize;
    if stride < tight {
        return Err(format!("readback stride {} is smaller than a tight row {}", stride, tight));
    }
    let needed = stride
        .checked_mul(rows)
        .ok_or_else(|| format!("{} rows of {} bytes overflow the address space", rows, stride))?;
    if img.data.len() < needed {
        return Err(format!("readback holds {} bytes, expected {} ({} rows of {})", img.data.len(), needed, rows, stride));
    }
    // tight <= stride, so tight * rows <= needed: this cannot overflow.
    let mut out = Vec::with_capacity(tight * rows);
    for row in 0..rows {
        let start = row * stride;
        out.extend_from_slice(&img.data[start..start + tight]);
    }
    Ok(out)
}
