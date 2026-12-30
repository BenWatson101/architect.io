//! Standalone PNG, JPG/JPEG, and native Windows PDF media importer + Iced image handle decoder.
//!
//! Normalizes every imported image or PDF page to compact RGBA + PNG/base64 so projects stay
//! 100% self-contained, portable, undoable, and exportable without any external DLLs.

use base64::Engine;
use iced::widget::image;
use std::path::Path;

const MAX_IMPORT_EDGE_PX: u32 = 2200;

#[derive(Debug, Clone)]
pub struct DecodedMediaFrame {
    pub png_base64: String,
    pub px_w: u32,
    pub px_h: u32,
    pub handle: image::Handle,
}

#[derive(Debug, Clone)]
pub enum ImportSourceKind {
    Image,
    Pdf {
        pdf_bytes: Vec<u8>,
        page_count: u32,
        selected_page: u32, // 0-indexed
    },
}

#[derive(Debug, Clone)]
pub struct MediaImportModalState {
    pub file_name: String,
    pub kind: ImportSourceKind,
    pub preview: DecodedMediaFrame,
    pub error: Option<String>,
}

impl MediaImportModalState {
    pub fn display_name(&self) -> String {
        match &self.kind {
            ImportSourceKind::Image => self.file_name.clone(),
            ImportSourceKind::Pdf {
                page_count,
                selected_page,
                ..
            } => {
                if *page_count > 1 {
                    format!("{} (p. {})", self.file_name, selected_page + 1)
                } else {
                    self.file_name.clone()
                }
            }
        }
    }

    pub fn select_pdf_page(&mut self, page_0: u32) {
        let ImportSourceKind::Pdf {
            ref pdf_bytes,
            page_count,
            ref mut selected_page,
        } = self.kind
        else {
            return;
        };
        if page_count == 0 {
            return;
        }
        let clamped = page_0.min(page_count - 1);
        if clamped == *selected_page {
            return;
        }
        match render_pdf_page(pdf_bytes, clamped, MAX_IMPORT_EDGE_PX) {
            Ok(frame) => {
                *selected_page = clamped;
                self.preview = frame;
                self.error = None;
            }
            Err(e) => {
                self.error = Some(e);
            }
        }
    }
}

pub fn load_import_file(path: &Path) -> Result<MediaImportModalState, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("Could not read file: {e}"))?;
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("Imported Media")
        .to_string();
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();

    if ext == "pdf" || bytes.starts_with(b"%PDF-") {
        let page_count = pdf_page_count(&bytes)?;
        if page_count == 0 {
            return Err("PDF file contains no pages".into());
        }
        let preview = render_pdf_page(&bytes, 0, MAX_IMPORT_EDGE_PX)?;
        return Ok(MediaImportModalState {
            file_name,
            kind: ImportSourceKind::Pdf {
                pdf_bytes: bytes,
                page_count,
                selected_page: 0,
            },
            preview,
            error: None,
        });
    }

    if ext == "png" || bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        let (w, h, rgba) = decode_png_to_rgba(&bytes)?;
        let preview = finalize_rgba_frame(w, h, rgba, Some(&bytes))?;
        return Ok(MediaImportModalState {
            file_name,
            kind: ImportSourceKind::Image,
            preview,
            error: None,
        });
    }

    if ext == "jpg" || ext == "jpeg" || bytes.starts_with(&[0xFF, 0xD8]) {
        let (w, h, rgba) = decode_jpeg_to_rgba(&bytes)?;
        let preview = finalize_rgba_frame(w, h, rgba, None)?;
        return Ok(MediaImportModalState {
            file_name,
            kind: ImportSourceKind::Image,
            preview,
            error: None,
        });
    }

    Err("Unsupported file format — select a PDF, PNG, or JPG image".into())
}

/// Decode a stored base64 PNG media annotation into an Iced GPU-ready `image::Handle`.
pub fn decode_png_base64_to_handle(png_base64: &str) -> Option<image::Handle> {
    let raw = base64::engine::general_purpose::STANDARD
        .decode(png_base64.as_bytes())
        .ok()?;
    let (w, h, rgba) = decode_png_to_rgba(&raw).ok()?;
    Some(image::Handle::from_rgba(w, h, rgba))
}

fn finalize_rgba_frame(
    w: u32,
    h: u32,
    rgba: Vec<u8>,
    original_png: Option<&[u8]>,
) -> Result<DecodedMediaFrame, String> {
    let (fw, fh, frgba, png_bytes) = if w.max(h) > MAX_IMPORT_EDGE_PX {
        let (dw, dh, drgba) = downscale_rgba_bilinear(w, h, &rgba, MAX_IMPORT_EDGE_PX);
        let encoded = encode_rgba_to_png(dw, dh, &drgba)?;
        (dw, dh, drgba, encoded)
    } else if let Some(orig) = original_png {
        (w, h, rgba, orig.to_vec())
    } else {
        let encoded = encode_rgba_to_png(w, h, &rgba)?;
        (w, h, rgba, encoded)
    };
    let png_base64 = base64::engine::general_purpose::STANDARD.encode(&png_bytes);
    let handle = image::Handle::from_rgba(fw, fh, frgba);
    Ok(DecodedMediaFrame {
        png_base64,
        px_w: fw,
        px_h: fh,
        handle,
    })
}

fn decode_png_to_rgba(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| format!("Invalid PNG file: {e}"))?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| format!("Could not decode PNG image: {e}"))?;
    buf.truncate(info.buffer_size());

    let px_count = (info.width as usize)
        .checked_mul(info.height as usize)
        .ok_or_else(|| "PNG dimensions overflow".to_string())?;
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity(px_count * 4);
            for &[r, g, b] in buf.as_chunks::<3>().0 {
                out.extend_from_slice(&[r, g, b, 255]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity(px_count * 4);
            for &g in &buf {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity(px_count * 4);
            for &[g, a] in buf.as_chunks::<2>().0 {
                out.extend_from_slice(&[g, g, g, a]);
            }
            out
        }
        other => return Err(format!("Unsupported PNG color format: {other:?}")),
    };
    if rgba.len() != px_count * 4 {
        return Err("Decoded PNG buffer size mismatch".into());
    }
    Ok((info.width, info.height, rgba))
}

fn decode_jpeg_to_rgba(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let mut decoder = zune_jpeg::JpegDecoder::new(bytes);
    decoder
        .decode_headers()
        .map_err(|e| format!("Invalid JPEG header: {e:?}"))?;
    let info = decoder
        .info()
        .ok_or_else(|| "Could not read JPEG metadata".to_string())?;
    let w = u32::from(info.width);
    let h = u32::from(info.height);
    let pixels = decoder
        .decode()
        .map_err(|e| format!("Could not decode JPEG image: {e:?}"))?;
    let px_count = (w as usize)
        .checked_mul(h as usize)
        .ok_or_else(|| "JPEG dimensions overflow".to_string())?;
    let rgba = if pixels.len() == px_count * 3 {
        let mut out = Vec::with_capacity(px_count * 4);
        for &[r, g, b] in pixels.as_chunks::<3>().0 {
            out.extend_from_slice(&[r, g, b, 255]);
        }
        out
    } else if pixels.len() == px_count {
        let mut out = Vec::with_capacity(px_count * 4);
        for &g in &pixels {
            out.extend_from_slice(&[g, g, g, 255]);
        }
        out
    } else if pixels.len() == px_count * 4 {
        // CMYK / 4-channel fallback -> simple CMYK-to-RGB conversion
        let mut out = Vec::with_capacity(px_count * 4);
        for &[c, m, y, k] in pixels.as_chunks::<4>().0 {
            let kf = f32::from(k) / 255.0;
            let r = (f32::from(c) * kf).round().clamp(0.0, 255.0) as u8;
            let g = (f32::from(m) * kf).round().clamp(0.0, 255.0) as u8;
            let b = (f32::from(y) * kf).round().clamp(0.0, 255.0) as u8;
            out.extend_from_slice(&[r, g, b, 255]);
        }
        out
    } else {
        return Err("Unsupported JPEG channel layout".into());
    };
    Ok((w, h, rgba))
}

fn encode_rgba_to_png(w: u32, h: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, w, h);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| format!("Failed to write PNG header: {e}"))?;
        writer
            .write_image_data(rgba)
            .map_err(|e| format!("Failed to write PNG pixels: {e}"))?;
    }
    Ok(out)
}

fn downscale_rgba_bilinear(w: u32, h: u32, src: &[u8], max_edge: u32) -> (u32, u32, Vec<u8>) {
    let scale = f64::from(max_edge) / f64::from(w.max(h).max(1));
    let nw = ((f64::from(w) * scale).round() as u32).max(1);
    let nh = ((f64::from(h) * scale).round() as u32).max(1);
    let mut dst = vec![0u8; (nw as usize) * (nh as usize) * 4];
    for dy in 0..nh {
        let sy = (f64::from(dy) + 0.5) * (f64::from(h) / f64::from(nh)) - 0.5;
        let y0 = (sy.floor().clamp(0.0, f64::from(h - 1))) as u32;
        let y1 = (y0 + 1).min(h - 1);
        let fy = (sy - f64::from(y0)).clamp(0.0, 1.0);
        for dx in 0..nw {
            let sx = (f64::from(dx) + 0.5) * (f64::from(w) / f64::from(nw)) - 0.5;
            let x0 = (sx.floor().clamp(0.0, f64::from(w - 1))) as u32;
            let x1 = (x0 + 1).min(w - 1);
            let fx = (sx - f64::from(x0)).clamp(0.0, 1.0);

            let idx = |x: u32, y: u32| ((y as usize) * (w as usize) + (x as usize)) * 4;
            let i00 = idx(x0, y0);
            let i10 = idx(x1, y0);
            let i01 = idx(x0, y1);
            let i11 = idx(x1, y1);
            let out_i = ((dy as usize) * (nw as usize) + (dx as usize)) * 4;
            for c in 0..4 {
                let top = f64::from(src[i00 + c]) * (1.0 - fx) + f64::from(src[i10 + c]) * fx;
                let bot = f64::from(src[i01 + c]) * (1.0 - fx) + f64::from(src[i11 + c]) * fx;
                dst[out_i + c] = (top * (1.0 - fy) + bot * fy).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    (nw, nh, dst)
}

#[cfg(windows)]
fn load_winrt_pdf(pdf_bytes: &[u8]) -> Result<windows::Data::Pdf::PdfDocument, String> {
    use windows::Data::Pdf::PdfDocument;
    use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream};

    let stream = InMemoryRandomAccessStream::new()
        .map_err(|e| format!("Failed to allocate PDF memory stream: {e}"))?;
    let out_stream = stream
        .GetOutputStreamAt(0)
        .map_err(|e| format!("Failed to open PDF output stream: {e}"))?;
    let writer = DataWriter::CreateDataWriter(&out_stream)
        .map_err(|e| format!("Failed to create PDF stream writer: {e}"))?;
    writer
        .WriteBytes(pdf_bytes)
        .map_err(|e| format!("Failed to write PDF bytes: {e}"))?;
    writer
        .StoreAsync()
        .map_err(|e| format!("Failed to store PDF stream: {e}"))?
        .join()
        .map_err(|e| format!("Failed to flush PDF bytes: {e}"))?;
    writer
        .FlushAsync()
        .map_err(|e| format!("Failed to flush PDF writer: {e}"))?
        .join()
        .map_err(|e| format!("PDF writer flush error: {e}"))?;
    stream
        .Seek(0)
        .map_err(|e| format!("Failed to rewind PDF stream: {e}"))?;

    PdfDocument::LoadFromStreamAsync(&stream)
        .map_err(|e| format!("Could not open PDF document: {e}"))?
        .join()
        .map_err(|e| format!("Could not parse PDF document (encrypted or invalid?): {e}"))
}

#[cfg(windows)]
fn pdf_page_count(pdf_bytes: &[u8]) -> Result<u32, String> {
    let doc = load_winrt_pdf(pdf_bytes)?;
    doc.PageCount()
        .map_err(|e| format!("Could not read PDF page count: {e}"))
}

#[cfg(not(windows))]
fn pdf_page_count(_pdf_bytes: &[u8]) -> Result<u32, String> {
    Err("PDF import is currently supported on Windows".into())
}

#[cfg(windows)]
fn render_pdf_page(
    pdf_bytes: &[u8],
    page_index_0: u32,
    max_edge_px: u32,
) -> Result<DecodedMediaFrame, String> {
    use windows::Data::Pdf::PdfPageRenderOptions;
    use windows::Storage::Streams::{DataReader, InMemoryRandomAccessStream};

    let doc = load_winrt_pdf(pdf_bytes)?;
    let page = doc
        .GetPage(page_index_0)
        .map_err(|e| format!("Could not open PDF page {}: {e}", page_index_0 + 1))?;
    let sz = page
        .Size()
        .map_err(|e| format!("Could not inspect PDF page dimensions: {e}"))?;
    let pw = f64::from(sz.Width).max(1.0);
    let ph = f64::from(sz.Height).max(1.0);
    let scale = f64::from(max_edge_px) / pw.max(ph);
    let dst_w = ((pw * scale).round() as u32).max(1);
    let dst_h = ((ph * scale).round() as u32).max(1);

    let opts = PdfPageRenderOptions::new()
        .map_err(|e| format!("Failed to create PDF render options: {e}"))?;
    opts.SetDestinationWidth(dst_w)
        .map_err(|e| format!("Failed to set PDF render width: {e}"))?;
    opts.SetDestinationHeight(dst_h)
        .map_err(|e| format!("Failed to set PDF render height: {e}"))?;

    let out_stream = InMemoryRandomAccessStream::new()
        .map_err(|e| format!("Failed to create PDF render buffer: {e}"))?;
    page.RenderWithOptionsToStreamAsync(&out_stream, &opts)
        .map_err(|e| format!("Failed to start PDF page render: {e}"))?
        .join()
        .map_err(|e| format!("Failed to render PDF page: {e}"))?;

    let total_size = out_stream
        .Size()
        .map_err(|e| format!("Failed to read rendered PDF byte count: {e}"))?
        as u32;
    if total_size == 0 {
        return Err("Rendered PDF page produced empty output".into());
    }
    let in_stream = out_stream
        .GetInputStreamAt(0)
        .map_err(|e| format!("Failed to open rendered PDF output stream: {e}"))?;
    let reader = DataReader::CreateDataReader(&in_stream)
        .map_err(|e| format!("Failed to create rendered PDF reader: {e}"))?;
    reader
        .LoadAsync(total_size)
        .map_err(|e| format!("Failed to load rendered PDF bytes: {e}"))?
        .join()
        .map_err(|e| format!("Failed to finish reading rendered PDF bytes: {e}"))?;
    let mut png_bytes = vec![0u8; total_size as usize];
    reader
        .ReadBytes(&mut png_bytes)
        .map_err(|e| format!("Failed to copy rendered PDF bytes: {e}"))?;

    let (w, h, rgba) = decode_png_to_rgba(&png_bytes)?;
    finalize_rgba_frame(w, h, rgba, Some(&png_bytes))
}

#[cfg(not(windows))]
fn render_pdf_page(
    _pdf_bytes: &[u8],
    _page_index_0: u32,
    _max_edge_px: u32,
) -> Result<DecodedMediaFrame, String> {
    Err("PDF import is currently supported on Windows".into())
}
