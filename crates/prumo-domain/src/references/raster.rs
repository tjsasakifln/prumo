//! PNG and JPEG references and assisted vectorisation of raster samples.
//!
//! The detector is deliberately simple and auditable: dark pixels below a
//! threshold form horizontal and vertical runs; runs in adjacent rows (or
//! columns) with nearly equal ends merge into one band. Each band becomes a
//! proposal with a confidence and its geometric difference to the drawn pixels.
//! Proposals are never applied by this module.
use super::{Limits, NativeUnits, P2, Parsed, ParsedEntity, Primitive, Raster, SourceLayer};
use serde::{Deserialize, Serialize};

pub(super) fn parse_png(bytes: &[u8], limits: &Limits) -> Result<Parsed, String> {
    let mut decoder = png::Decoder::new_with_limits(
        std::io::Cursor::new(bytes),
        png::Limits {
            bytes: limits.max_pixels.saturating_mul(8),
        },
    );
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder
        .read_info()
        .map_err(|e| format!("PNG malformado ou fora dos limites: {e}."))?;
    let (width, height) = reader.info().size();
    if width == 0
        || height == 0
        || width > limits.max_raster_side
        || height > limits.max_raster_side
        || u64::from(width) * u64::from(height) > limits.max_pixels as u64
    {
        return Err(format!(
            "Imagem {width}×{height} fora do limite ({} px por lado, {} px no total).",
            limits.max_raster_side, limits.max_pixels
        ));
    }
    let size = reader
        .output_buffer_size()
        .ok_or("PNG com dimensões não representáveis.")?;
    let mut buffer = vec![0; size];
    let info = reader
        .next_frame(&mut buffer)
        .map_err(|e| format!("PNG malformado: {e}."))?;
    let channels = match info.color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Indexed => return Err("PNG indexado não expandido.".into()),
    };
    if info.bit_depth != png::BitDepth::Eight {
        return Err("Profundidade de cor PNG não suportada após normalização.".into());
    }
    let mut gray = Vec::with_capacity(width as usize * height as usize);
    for y in 0..height as usize {
        let line = &buffer[y * info.line_size..(y + 1) * info.line_size];
        for x in 0..width as usize {
            let p = &line[x * channels..(x + 1) * channels];
            let (value, alpha) = match channels {
                1 => (u32::from(p[0]), 255),
                2 => (u32::from(p[0]), u32::from(p[1])),
                3 => (luma(p), 255),
                _ => (luma(p), u32::from(p[3])),
            };
            // Transparent pixels are composed over white paper.
            gray.push(((value * alpha + 255 * (255 - alpha)) / 255) as u8);
        }
    }
    Ok(image_only(Raster {
        width,
        height,
        gray,
    }))
}

/// JPEG as gray samples. The decoder runs without its SIMD paths, so the same
/// file gives the same samples on every platform; strict mode refuses
/// truncated data instead of filling it. CMYK is refused: whether its samples
/// are inverted depends on application markers this reader does not guess.
pub(super) fn jpeg_gray(bytes: &[u8], limits: &Limits) -> Result<(Raster, u8), String> {
    use zune_jpeg::JpegDecoder;
    use zune_jpeg::zune_core::{
        bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions,
    };
    let options = DecoderOptions::new_safe()
        .set_strict_mode(true)
        .set_max_width(limits.max_raster_side as usize)
        .set_max_height(limits.max_raster_side as usize)
        .jpeg_set_max_scans(32);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    let malformed = |e| format!("JPEG malformado ou fora dos limites: {e:?}.");
    decoder.decode_headers().map_err(malformed)?;
    let (width, height) = decoder
        .dimensions()
        .ok_or("JPEG sem dimensões declaradas.")?;
    if width == 0 || height == 0 || width.saturating_mul(height) > limits.max_pixels {
        return Err(format!(
            "Imagem {width}×{height} fora do limite ({} px por lado, {} px no total).",
            limits.max_raster_side, limits.max_pixels
        ));
    }
    let channels = match decoder.input_colorspace() {
        Some(ColorSpace::Luma) => 1,
        Some(ColorSpace::YCbCr | ColorSpace::RGB) => 3,
        other => {
            return Err(format!(
                "JPEG com espaço de cor {other:?} não suportado; converta para RGB ou tons de cinza."
            ));
        }
    };
    let output = if channels == 1 {
        ColorSpace::Luma
    } else {
        ColorSpace::RGB
    };
    decoder.set_options(options.jpeg_set_out_colorspace(output));
    let samples = decoder.decode().map_err(malformed)?;
    if samples.len() != width * height * channels {
        return Err("JPEG com quantidade de amostras diferente das dimensões.".into());
    }
    let orientation = decoder.exif().map_or(1, |exif| exif_orientation(exif));
    let gray = if channels == 1 {
        samples
    } else {
        samples
            .as_chunks::<3>()
            .0
            .iter()
            .map(|p| luma(p) as u8)
            .collect()
    };
    Ok((
        Raster {
            width: width as u32,
            height: height as u32,
            gray,
        },
        orientation,
    ))
}

pub(super) fn parse_jpeg(bytes: &[u8], limits: &Limits) -> Result<Parsed, String> {
    let (raster, orientation) = jpeg_gray(bytes, limits)?;
    let mut parsed = image_only(upright(raster, orientation));
    if orientation != 1 {
        parsed.warnings.push(format!(
            "A foto declara orientação EXIF {orientation}: foi lida na posição de exibição."
        ));
    }
    Ok(parsed)
}

/// Orientation (tag 0x0112, 1 to 8) of the first image directory of an EXIF
/// block. Absent, malformed or out of range values mean "as stored".
fn exif_orientation(exif: &[u8]) -> u8 {
    let read = || {
        let tiff = exif.strip_prefix(b"Exif\0\0").unwrap_or(exif);
        let little = match tiff.get(..2)? {
            b"II" => true,
            b"MM" => false,
            _ => return None,
        };
        let short = |at: usize| {
            let b: [u8; 2] = tiff.get(at..at.checked_add(2)?)?.try_into().ok()?;
            Some(if little {
                u16::from_le_bytes(b)
            } else {
                u16::from_be_bytes(b)
            })
        };
        let b: [u8; 4] = tiff.get(4..8)?.try_into().ok()?;
        let directory = if little {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        } as usize;
        (0..usize::from(short(directory)?)).find_map(|i| {
            let entry = directory.checked_add(2 + 12 * i)?;
            (short(entry)? == 0x0112).then(|| short(entry + 8))?
        })
    };
    match read() {
        Some(value @ 1..=8) => value as u8,
        _ => 1,
    }
}

/// Raster turned to the position in which viewers show it.
fn upright(raster: Raster, orientation: u8) -> Raster {
    let (w, h) = (raster.width as usize, raster.height as usize);
    // Stored sample shown at (x, y), for each EXIF orientation.
    let source = |x: usize, y: usize| match orientation {
        2 => (w - 1 - x, y),
        3 => (w - 1 - x, h - 1 - y),
        4 => (x, h - 1 - y),
        5 => (y, x),
        6 => (y, h - 1 - x),
        7 => (w - 1 - y, h - 1 - x),
        8 => (w - 1 - y, x),
        _ => (x, y),
    };
    if orientation == 1 {
        return raster;
    }
    let (width, height) = if orientation >= 5 { (h, w) } else { (w, h) };
    let mut gray = Vec::with_capacity(w * h);
    for y in 0..height {
        for x in 0..width {
            let (column, row) = source(x, y);
            gray.push(raster.gray[row * w + column]);
        }
    }
    Raster {
        width: width as u32,
        height: height as u32,
        gray,
    }
}

fn image_only(raster: Raster) -> Parsed {
    let Raster { width, height, .. } = raster;
    Parsed {
        entities: vec![ParsedEntity {
            index: 0,
            layer: "Imagem".into(),
            primitive: Primitive::Image {
                origin: [0.0, 0.0],
                u: [f64::from(width), 0.0],
                v: [0.0, f64::from(height)],
                width_px: width,
                height_px: height,
                raster: Some(0),
            },
        }],
        layers: vec![SourceLayer {
            name: "Imagem".into(),
            off: false,
            frozen: false,
            declared: false,
        }],
        native: NativeUnits::Pixel { width, height },
        rasters: vec![raster],
        warnings: vec![
            "Imagem sem escala: calibre por duas distâncias conhecidas antes de medir ou converter."
                .into(),
        ],
    }
}

fn luma(p: &[u8]) -> u32 {
    (u32::from(p[0]) * 299 + u32::from(p[1]) * 587 + u32::from(p[2]) * 114) / 1000
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VectorizeOptions {
    /// Gray level (0 black, 255 white) below which a pixel is considered drawn.
    pub threshold: u8,
    /// Minimum run length in pixels.
    pub min_length_px: u32,
    /// Bands thicker than this are filled areas, not lines.
    pub max_thickness_px: u32,
}
impl Default for VectorizeOptions {
    fn default() -> Self {
        Self {
            threshold: 128,
            min_length_px: 20,
            max_thickness_px: 40,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceDirection {
    Horizontal,
    Vertical,
}

/// A detected band in pixel coordinates (x right, y down, pixel edges).
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Band {
    pub direction: TraceDirection,
    pub a_px: P2,
    pub b_px: P2,
    pub thickness_px: u32,
    pub confidence: f64,
    pub geometric_difference_px: f64,
}

#[derive(Clone, Copy)]
struct Run {
    across: usize,
    start: usize,
    end: usize,
}

/// Upper bound on open and closed bands kept while scanning one direction.
const MAX_BANDS: usize = 200_000;

pub(super) fn detect(raster: &Raster, options: VectorizeOptions, cap: usize) -> (Vec<Band>, bool) {
    let mut bands = Vec::new();
    let w = raster.width as usize;
    let h = raster.height as usize;
    let dark = |x: usize, y: usize| raster.gray[y * w + x] < options.threshold;
    for direction in [TraceDirection::Horizontal, TraceDirection::Vertical] {
        let (lines, length) = match direction {
            TraceDirection::Horizontal => (h, w),
            TraceDirection::Vertical => (w, h),
        };
        let at = |line: usize, along: usize| match direction {
            TraceDirection::Horizontal => dark(along, line),
            TraceDirection::Vertical => dark(line, along),
        };
        let mut open: Vec<Vec<Run>> = Vec::new();
        let mut closed: Vec<Vec<Run>> = Vec::new();
        for line in 0..lines {
            let mut runs = Vec::new();
            let mut along = 0;
            while along < length {
                if at(line, along) {
                    let start = along;
                    while along < length && at(line, along) {
                        along += 1;
                    }
                    if along - start >= options.min_length_px as usize {
                        runs.push(Run {
                            across: line,
                            start,
                            end: along,
                        });
                    }
                } else {
                    along += 1;
                }
            }
            // Runs are sorted by start: candidates for a band lie in a window
            // found by binary search, so each line costs O(bands · log runs).
            let starts: Vec<usize> = runs.iter().map(|r| r.start).collect();
            let mut slots: Vec<Option<Run>> = runs.into_iter().map(Some).collect();
            let mut next_open = Vec::new();
            for band in std::mem::take(&mut open) {
                let last = *band.last().expect("bands are never empty");
                let from = starts.partition_point(|start| start + 2 < last.start);
                let found = (from..slots.len())
                    .take_while(|k| starts[*k] <= last.start + 2)
                    .find(|k| {
                        slots[*k].is_some_and(|r| {
                            r.start.abs_diff(last.start) <= 2 && r.end.abs_diff(last.end) <= 2
                        })
                    });
                if let Some(k) = found {
                    let mut band = band;
                    band.push(slots[k].take().expect("slot checked"));
                    next_open.push(band);
                } else {
                    closed.push(band);
                }
            }
            next_open.extend(slots.into_iter().flatten().map(|r| vec![r]));
            open = next_open;
            // Bound memory before thickness filtering: a hostile pattern can
            // open millions of one-line bands.
            if open.len() + closed.len() > MAX_BANDS {
                return (bands, true);
            }
        }
        closed.extend(open);
        for band in closed {
            let thickness = band.len();
            if thickness > options.max_thickness_px as usize {
                continue;
            }
            let start = band.iter().map(|r| r.start as f64).sum::<f64>() / thickness as f64;
            let end = band.iter().map(|r| r.end as f64).sum::<f64>() / thickness as f64;
            let first = band[0].across as f64;
            let centre = first + thickness as f64 / 2.0;
            let difference = band
                .iter()
                .map(|r| {
                    (r.start as f64 - start)
                        .abs()
                        .max((r.end as f64 - end).abs())
                })
                .fold(0.0, f64::max);
            let middle = band[thickness / 2].across;
            let (s, e) = (start.round() as usize, (end.round() as usize).min(length));
            let covered = (s..e).filter(|along| at(middle, *along)).count();
            let coverage = covered as f64 / (e - s).max(1) as f64;
            let confidence = coverage * (1.0 - 0.5 * (difference / thickness as f64).min(1.0));
            let (a_px, b_px) = match direction {
                TraceDirection::Horizontal => ([start, centre], [end, centre]),
                TraceDirection::Vertical => ([centre, start], [centre, end]),
            };
            bands.push(Band {
                direction,
                a_px,
                b_px,
                thickness_px: thickness as u32,
                confidence: (confidence * 1000.0).round() / 1000.0,
                geometric_difference_px: difference,
            });
            if bands.len() >= cap {
                return (bands, true);
            }
        }
    }
    (bands, false)
}
