//! Decoded bitmaps: decoding, PNG encoding and resampling.

use crate::pixel;
use std::io::Cursor;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// An immutable premultiplied RGBA8 bitmap, with resized copies cached inside.
pub struct Image {
    pub w: u32,
    pub h: u32,
    pub data: Vec<u32>,
    pub opaque: bool,
    /// Unique per decoded image; equal ids mean equal pixels.
    pub id: u64,
    resized: Mutex<Vec<Arc<Image>>>,
}

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Image#{}({}x{})", self.id, self.w, self.h)
    }
}

impl PartialEq for Image {
    fn eq(&self, o: &Self) -> bool {
        self.id == o.id
    }
}

/// An animation: frames with their display time in milliseconds.
pub struct Frames {
    pub frames: Vec<(Arc<Image>, u32)>,
    /// 0 means forever.
    pub loops: u32,
}

impl Image {
    pub fn from_premul(w: u32, h: u32, data: Vec<u32>) -> Self {
        assert_eq!(data.len(), w as usize * h as usize);
        let opaque = data.iter().all(|p| p >> 24 == 255);
        Self { w, h, data, opaque, id: NEXT_ID.fetch_add(1, Ordering::Relaxed), resized: Mutex::default() }
    }

    /// From straight-alpha RGBA bytes.
    pub fn from_rgba(w: u32, h: u32, rgba: &[u8]) -> Self {
        let data = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&[r, g, b, a]| crate::Color::rgba(r, g, b, a).premul())
            .collect();
        Self::from_premul(w, h, data)
    }

    /// Straight-alpha RGBA bytes.
    pub fn to_rgba(&self) -> Vec<u8> {
        self.data.iter().flat_map(|&p| pixel::unpremul(p)).collect()
    }

    /// Resampled copy, cached. Downscaling averages the covered area; upscaling is bilinear.
    pub fn resized(self: &Arc<Self>, w: u32, h: u32) -> Arc<Image> {
        if (w, h) == (self.w, self.h) || w == 0 || h == 0 {
            return self.clone();
        }
        let find = |c: &[Arc<Image>]| c.iter().find(|i| i.w == w && i.h == h).cloned();
        if let Some(i) = find(&self.resized.lock().unwrap()) {
            return i;
        }
        // Resample outside the lock; a racing thread at worst repeats the work.
        let img = Arc::new(Image::from_premul(w, h, resample(&self.data, self.w, self.h, w, h)));
        let mut cache = self.resized.lock().unwrap();
        if let Some(i) = find(&cache) {
            return i;
        }
        if cache.len() >= 4 {
            cache.remove(0);
        }
        cache.push(img.clone());
        img
    }

    #[inline(always)]
    pub fn px(&self, x: i32, y: i32) -> u32 {
        self.data[y as usize * self.w as usize + x as usize]
    }
}

/// Filter weights for one axis: start index and weights per output pixel.
fn weights(src: u32, dst: u32) -> Vec<(usize, Vec<f32>)> {
    let ratio = src as f32 / dst as f32;
    let support = ratio.max(1.0);
    (0..dst)
        .map(|i| {
            let c = (i as f32 + 0.5) * ratio;
            let lo = ((c - support).floor().max(0.0)) as usize;
            let hi = ((c + support).ceil() as usize).min(src as usize);
            let mut w: Vec<f32> =
                (lo..hi).map(|p| (1.0 - ((p as f32 + 0.5 - c) / support).abs()).max(0.0)).collect();
            let sum: f32 = w.iter().sum();
            if sum <= 0.0 {
                return ((c as usize).min(src as usize - 1), vec![1.0]);
            }
            w.iter_mut().for_each(|v| *v /= sum);
            (lo, w)
        })
        .collect()
}

fn resample(data: &[u32], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u32> {
    let (wx, wy) = (weights(sw, dw), weights(sh, dh));
    let src: &[[u8; 4]] = bytemuck::cast_slice(data);
    let row_w = dw as usize;
    // Horizontal pass, computed lazily per needed source row.
    let mut tmp = vec![[0f32; 4]; row_w * sh as usize];
    for (y, out) in tmp.chunks_exact_mut(row_w).enumerate() {
        let row = &src[y * sw as usize..][..sw as usize];
        for (o, (lo, w)) in out.iter_mut().zip(&wx) {
            let mut a = [0f32; 4];
            for (p, &k) in row[*lo..].iter().zip(w) {
                for c in 0..4 {
                    a[c] += p[c] as f32 * k;
                }
            }
            *o = a;
        }
    }
    let mut out = Vec::with_capacity(row_w * dh as usize);
    let mut line = vec![[0f32; 4]; row_w];
    for (lo, w) in &wy {
        line.fill([0.0; 4]);
        for (j, &k) in w.iter().enumerate() {
            for (l, t) in line.iter_mut().zip(&tmp[(lo + j) * row_w..][..row_w]) {
                for c in 0..4 {
                    l[c] += t[c] * k;
                }
            }
        }
        out.extend(line.iter().map(|p| u32::from_le_bytes(p.map(|v| (v + 0.5) as u8))));
    }
    out
}

/// Decodes the first frame of PNG, JPEG, GIF, WebP, BMP or ICO data.
pub fn decode(bytes: &[u8]) -> Result<Image, String> {
    if bytes.starts_with(b"\x89PNG") {
        decode_png(bytes)
    } else if bytes.starts_with(b"\xff\xd8") {
        decode_jpeg(bytes)
    } else if bytes.starts_with(b"GIF8") {
        let mut f = decode_gif(bytes, 1)?;
        let img = f.frames.pop().ok_or("empty gif")?.0;
        Arc::into_inner(img).ok_or_else(|| "shared frame".into())
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        decode_webp(bytes)
    } else if bytes.starts_with(b"BM") {
        let off = u32_at(bytes, 10)? as usize;
        decode_dib(bytes.get(14..).ok_or("short bmp")?, Some(off.saturating_sub(14)), false)
    } else if bytes.starts_with(&[0, 0, 1, 0]) || bytes.starts_with(&[0, 0, 2, 0]) {
        decode_ico(bytes)
    } else {
        Err("unknown image format".into())
    }
}

/// Decodes the frames, as many as fit into a quarter of a gigabyte. Still images give a single one.
pub fn decode_frames(bytes: &[u8]) -> Result<Frames, String> {
    let fitting = |w: u32, h: u32| ((1 << 26) / (w as usize * h as usize).max(1)).max(1);
    if bytes.starts_with(b"GIF8") {
        let size = |i: usize| bytes.get(i..i + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]) as u32);
        return decode_gif(bytes, fitting(size(6), size(8)));
    }
    if bytes.starts_with(b"RIFF") {
        let mut d = image_webp::WebPDecoder::new(Cursor::new(bytes)).map_err(err)?;
        if d.is_animated() {
            let (w, h) = d.dimensions();
            let mut frames = Vec::new();
            let loops = match d.loop_count() {
                image_webp::LoopCount::Forever => 0,
                image_webp::LoopCount::Times(n) => n.get() as u32,
            };
            let mut buf = vec![0; d.output_buffer_size().ok_or("too large")?];
            for _ in 0..(d.num_frames() as usize).min(fitting(w, h)) {
                let ms = d.read_frame(&mut buf).map_err(err)?;
                frames.push((Arc::new(from_channels(w, h, &buf, d.has_alpha())), ms));
            }
            return Ok(Frames { frames, loops });
        }
    }
    Ok(Frames { frames: vec![(Arc::new(decode(bytes)?), 0)], loops: 0 })
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn from_channels(w: u32, h: u32, buf: &[u8], alpha: bool) -> Image {
    if alpha {
        Image::from_rgba(w, h, buf)
    } else {
        let px = buf.as_chunks::<3>().0.iter().map(|&[r, g, b]| u32::from_le_bytes([r, g, b, 255]));
        Image::from_premul(w, h, px.collect())
    }
}

fn decode_png(bytes: &[u8]) -> Result<Image, String> {
    let mut d = png::Decoder::new(Cursor::new(bytes));
    d.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
    let mut r = d.read_info().map_err(err)?;
    let mut buf = vec![0; r.output_buffer_size().ok_or("too large")?];
    let info = r.next_frame(&mut buf).map_err(err)?;
    buf.truncate(info.buffer_size());
    Ok(match info.color_type {
        png::ColorType::Grayscale => {
            let rgb: Vec<u8> = buf.iter().flat_map(|&v| [v, v, v]).collect();
            from_channels(info.width, info.height, &rgb, false)
        }
        png::ColorType::GrayscaleAlpha => {
            let rgba: Vec<u8> = buf.as_chunks::<2>().0.iter().flat_map(|&[v, a]| [v, v, v, a]).collect();
            from_channels(info.width, info.height, &rgba, true)
        }
        t => from_channels(info.width, info.height, &buf, t == png::ColorType::Rgba),
    })
}

fn decode_jpeg(bytes: &[u8]) -> Result<Image, String> {
    use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
    let opts = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut d = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), opts);
    let buf = d.decode().map_err(|e| format!("{e:?}"))?;
    let (w, h) = d.output_dimensions().ok_or("no size")?;
    let img = from_channels(w as u32, h as u32, &buf, false);
    Ok(orient(img, d.exif().map_or(1, |e| exif_orientation(e))))
}

/// Finds the orientation tag (0x0112) in EXIF data.
fn exif_orientation(e: &[u8]) -> u16 {
    let e = e.strip_prefix(b"Exif\0\0").unwrap_or(e);
    let le = e.starts_with(b"II");
    let u16_at = |i: usize| -> Option<u16> {
        let b = [*e.get(i)?, *e.get(i + 1)?];
        Some(if le { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
    };
    let u32_at = |i: usize| -> Option<u32> {
        let (a, b) = (u16_at(i)? as u32, u16_at(i + 2)? as u32);
        Some(if le { a | b << 16 } else { a << 16 | b })
    };
    let find = || {
        let ifd = u32_at(4)? as usize;
        (0..u16_at(ifd)? as usize).map(|i| ifd + 2 + i * 12).find_map(|p| (u16_at(p)? == 0x112).then(|| u16_at(p + 8))?)
    };
    find().unwrap_or(1)
}

fn orient(img: Image, o: u16) -> Image {
    if !(2..=8).contains(&o) {
        return img;
    }
    let (w, h) = (img.w as i32, img.h as i32);
    let (nw, nh) = if o >= 5 { (h, w) } else { (w, h) };
    let mut out = Vec::with_capacity(img.data.len());
    for y in 0..nh {
        for x in 0..nw {
            let (sx, sy) = match o {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (y, h - 1 - x),
                7 => (w - 1 - y, h - 1 - x),
                _ => (w - 1 - y, x),
            };
            out.push(img.px(sx, sy));
        }
    }
    Image::from_premul(nw as u32, nh as u32, out)
}

fn decode_gif(bytes: &[u8], max: usize) -> Result<Frames, String> {
    let mut o = gif::DecodeOptions::new();
    o.set_color_output(gif::ColorOutput::RGBA);
    let mut d = o.read_info(bytes).map_err(err)?;
    let (w, h) = (d.width() as usize, d.height() as usize);
    let mut canvas = vec![0u32; w * h];
    let mut frames = Vec::new();
    while frames.len() < max {
        let f = match d.read_next_frame() {
            Ok(Some(f)) => f,
            // Tracking pixels without colors: nothing to see, but no error either.
            Err(e) if frames.is_empty() && e.to_string().contains("no color table") => {
                frames.push((Arc::new(Image::from_premul(w as u32, h as u32, canvas)), 100));
                break;
            }
            // A truncated file still shows what was decoded.
            Err(e) if frames.is_empty() => return Err(err(e)),
            _ => break,
        };
        let before = (f.dispose == gif::DisposalMethod::Previous).then(|| canvas.clone());
        let (fx, fy, fw) = (f.left as usize, f.top as usize, f.width as usize);
        let px = f.buffer.as_chunks::<4>().0;
        for (i, p) in px.iter().enumerate() {
            let (x, y) = (fx + i % fw, fy + i / fw);
            if p[3] != 0 && x < w && y < h {
                canvas[y * w + x] = u32::from_le_bytes(*p);
            }
        }
        let delay = if f.delay < 2 { 100 } else { f.delay as u32 * 10 };
        frames.push((Arc::new(Image::from_premul(w as u32, h as u32, canvas.clone())), delay));
        match f.dispose {
            gif::DisposalMethod::Background => {
                for y in fy..(fy + f.height as usize).min(h) {
                    canvas[y * w + fx.min(w)..y * w + (fx + fw).min(w)].fill(0);
                }
            }
            gif::DisposalMethod::Previous => canvas = before.unwrap_or_default(),
            _ => {}
        }
    }
    let loops = match d.repeat() {
        gif::Repeat::Infinite => 0,
        gif::Repeat::Finite(n) => n as u32 + 1,
    };
    Ok(Frames { frames, loops })
}

fn decode_webp(bytes: &[u8]) -> Result<Image, String> {
    let mut d = image_webp::WebPDecoder::new(Cursor::new(bytes)).map_err(err)?;
    let (w, h) = d.dimensions();
    let mut buf = vec![0; d.output_buffer_size().ok_or("too large")?];
    d.read_image(&mut buf).map_err(err)?;
    Ok(from_channels(w, h, &buf, d.has_alpha()))
}

fn u16_at(b: &[u8], i: usize) -> Result<u16, String> {
    Ok(u16::from_le_bytes(b.get(i..i + 2).ok_or("truncated")?.try_into().unwrap()))
}

fn u32_at(b: &[u8], i: usize) -> Result<u32, String> {
    Ok(u32::from_le_bytes(b.get(i..i + 4).ok_or("truncated")?.try_into().unwrap()))
}

fn decode_ico(b: &[u8]) -> Result<Image, String> {
    let n = u16_at(b, 4)? as usize;
    // Prefer the largest entry, then the deepest.
    let best = (0..n)
        .filter_map(|i| {
            let e = b.get(6 + i * 16..22 + i * 16)?;
            let side = if e[0] == 0 { 256 } else { e[0] as u32 };
            Some(((side, u16_at(e, 6).ok()?), u32_at(e, 8).ok()? as usize, u32_at(e, 12).ok()? as usize))
        })
        .max_by_key(|e| e.0)
        .ok_or("empty ico")?;
    let data = b.get(best.2..best.2.saturating_add(best.1)).ok_or("truncated ico")?;
    if data.starts_with(b"\x89PNG") { decode_png(data) } else { decode_dib(data, None, true) }
}

/// Decodes an uncompressed device-independent bitmap (BMP body, or ICO entry with its AND mask).
fn decode_dib(b: &[u8], pixels: Option<usize>, ico: bool) -> Result<Image, String> {
    let hdr = u32_at(b, 0)? as usize;
    if hdr < 40 {
        return Err("unsupported bmp header".into());
    }
    let w = u32_at(b, 4)? as i32;
    let h = u32_at(b, 8)? as i32;
    let bpp = u16_at(b, 14)? as usize;
    let comp = u32_at(b, 16)?;
    let (flip, mut h) = (h > 0, h.unsigned_abs() as usize);
    if ico {
        h /= 2;
    }
    let w = usize::try_from(w).map_err(err)?;
    if w == 0 || h == 0 || w > 1 << 15 || h > 1 << 15 || !(comp == 0 || comp == 3) {
        return Err("unsupported bmp".into());
    }
    let used = u32_at(b, 32)? as usize;
    let colors = if bpp <= 8 { if used == 0 { 1 << bpp } else { used } } else { 0 };
    let masks = if comp == 3 && hdr == 40 { 12 } else { 0 };
    let start = pixels.unwrap_or(hdr + masks + colors * 4);
    let stride = (w * bpp).div_ceil(32) * 4;
    let data = b.get(start..).ok_or("truncated bmp")?;
    if data.len() < stride * h {
        return Err("truncated bmp".into());
    }
    let mut rgba = vec![0u8; w * h * 4];
    for y in 0..h {
        let row = &data[stride * if flip { h - 1 - y } else { y }..];
        for x in 0..w {
            let o = &mut rgba[(y * w + x) * 4..][..4];
            match bpp {
                32 => o.copy_from_slice(&[row[x * 4 + 2], row[x * 4 + 1], row[x * 4], row[x * 4 + 3]]),
                24 => o.copy_from_slice(&[row[x * 3 + 2], row[x * 3 + 1], row[x * 3], 255]),
                16 => {
                    let v = u16::from_le_bytes([row[x * 2], row[x * 2 + 1]]);
                    let c = |s: u16| ((v >> s & 31) * 255 / 31) as u8;
                    o.copy_from_slice(&[c(10), c(5), c(0), 255]);
                }
                1 | 4 | 8 => {
                    let i = row[x * bpp / 8] >> (8 - bpp - (x * bpp) % 8) & ((1u16 << bpp) - 1) as u8;
                    let p = b.get(hdr + i as usize * 4..).filter(|p| p.len() >= 3).ok_or("bad palette")?;
                    o.copy_from_slice(&[p[2], p[1], p[0], 255]);
                }
                _ => return Err("unsupported bmp depth".into()),
            }
        }
    }
    if bpp == 32 && rgba.as_chunks::<4>().0.iter().all(|p| p[3] == 0) {
        rgba.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p[3] = 255);
    }
    if ico && bpp < 32 {
        let mstride = w.div_ceil(32) * 4;
        let mask = &data[stride * h..];
        if mask.len() >= mstride * h {
            for y in 0..h {
                for x in 0..w {
                    if mask[mstride * (h - 1 - y) + x / 8] >> (7 - x % 8) & 1 == 1 {
                        rgba[(y * w + x) * 4 + 3] = 0;
                    }
                }
            }
        }
    }
    Ok(Image::from_rgba(w as u32, h as u32, &rgba))
}

/// Encodes premultiplied pixels as PNG.
pub fn encode_png(w: u32, h: u32, data: &[u32]) -> Vec<u8> {
    let mut out = Vec::new();
    let opaque = data.iter().all(|p| p >> 24 == 255);
    let bytes: Vec<u8> = if opaque {
        data.iter().flat_map(|p| [*p as u8, (p >> 8) as u8, (p >> 16) as u8]).collect()
    } else {
        data.iter().flat_map(|&p| pixel::unpremul(p)).collect()
    };
    let mut e = png::Encoder::new(&mut out, w, h);
    e.set_color(if opaque { png::ColorType::Rgb } else { png::ColorType::Rgba });
    e.set_compression(png::Compression::Fast);
    // Writing to memory cannot fail, and the buffer size matches the header.
    let mut wr = e.write_header().expect("png header");
    wr.write_image_data(&bytes).expect("png data");
    drop(wr);
    out
}

/// Encodes premultiplied pixels as JPEG, over black. `quality` goes from 0 to 1.
pub fn encode_jpeg(w: u32, h: u32, data: &[u32], quality: f32) -> Vec<u8> {
    let mut out = Vec::new();
    let bytes: Vec<u8> = data.iter().flat_map(|p| [*p as u8, (p >> 8) as u8, (p >> 16) as u8]).collect();
    let side = |n: u32| u16::try_from(n).unwrap_or(0);
    let e = jpeg_encoder::Encoder::new(&mut out, (quality.clamp(0.0, 1.0) * 100.0).round().max(1.0) as u8);
    // Fails for pictures that are empty or too large for the format.
    match e.encode(&bytes, side(w), side(h), jpeg_encoder::ColorType::Rgb) {
        Ok(()) => out,
        Err(_) => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jpeg_roundtrip() {
        let img = decode(&encode_jpeg(16, 8, &[0xff00_80ff; 128], 0.9)).unwrap();
        let [r, g, b, a] = pixel::unpremul(img.data[20]);
        assert!((img.w, img.h, a) == (16, 8, 255) && r > 250 && g.abs_diff(128) < 4 && b < 5, "{r} {g} {b}");
        assert!(encode_jpeg(0, 0, &[], 0.9).is_empty());
    }
    #[test]
    fn gif_without_colors() {
        let img = decode(b"GIF89a\x01\0\x01\0\0\0\0,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0;").unwrap();
        assert_eq!((img.w, img.h, img.data[0]), (1, 1, 0));
    }
    #[test]
    fn png_roundtrip_and_resize() {
        let px: Vec<u32> = (0..64 * 32).map(|i| if i % 64 < 32 { 0xff00_00ff } else { 0xffff_0000 }).collect();
        let img = Arc::new(decode(&encode_png(64, 32, &px)).unwrap());
        assert_eq!(img.data, px);
        let s = img.resized(8, 4);
        assert_eq!((s.w, s.h), (8, 4));
        assert_eq!(s.data[0], 0xff00_00ff);
        assert_eq!(s.data[7], 0xffff_0000);
        assert!(Arc::ptr_eq(&s, &img.resized(8, 4)));
    }
}
