//! PRU-017: referências raster (PNG ou imagem de PDF), conferência de
//! deformação por pontos de controle e vetorização assistida.
//!
//! A vetorização propõe segmentos horizontais e verticais a partir de faixas
//! escuras contínuas. Cada proposta traz confiança (fração de pixels escuros na
//! faixa) e diferença geométrica (meia espessura da faixa, na unidade do
//! desenho). Propostas nunca viram peças sem conferência. A conferência por
//! pontos de controle ajusta uma transformação afim por mínimos quadrados e
//! expõe escala por eixo, cisalhamento e resíduos: imagem esticada, inclinada
//! ou com perspectiva fica identificável antes de qualquer promoção.
use nalgebra::{DMatrix, DVector};
use serde::{Deserialize, Serialize};

pub const MAX_RASTER_PIXELS: u64 = 40_000_000;
pub const MAX_PROPOSALS: usize = 2_000;

fn invalid(message: impl Into<String>) -> crate::DomainError {
    crate::DomainError::InvalidModel(message.into())
}

#[derive(Clone, Debug)]
pub struct Raster {
    pub width: u32,
    pub height: u32,
    /// Tons de cinza de 8 bits, linhas a partir do topo.
    pub luma: Vec<u8>,
}

pub fn decode_png(bytes: &[u8]) -> Result<Raster, crate::DomainError> {
    let mut reader =
        image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(512 * 1024 * 1024);
    limits.max_image_width = Some(20_000);
    limits.max_image_height = Some(20_000);
    reader.limits(limits);
    let decoded = reader
        .decode()
        .map_err(|e| invalid(format!("PNG recusado: {e}")))?;
    let luma = decoded.to_luma8();
    let (width, height) = luma.dimensions();
    if u64::from(width) * u64::from(height) > MAX_RASTER_PIXELS {
        return Err(invalid("A imagem excede 40 megapixels."));
    }
    Ok(Raster {
        width,
        height,
        luma: luma.into_raw(),
    })
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ControlPoint {
    /// Posição medida no desenho (pixels ou pontos da página, eixo Y para cima).
    #[serde(deserialize_with = "crate::numeric::vector2")]
    pub drawing: [f64; 2],
    /// Posição conhecida em metros no sistema da referência.
    #[serde(deserialize_with = "crate::numeric::vector2")]
    pub known_m: [f64; 2],
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AffineFit {
    /// x' = a x + b y + c; y' = d x + e y + f.
    #[serde(deserialize_with = "crate::numeric::vector6")]
    pub coefficients: [f64; 6],
    #[serde(deserialize_with = "crate::numeric::scalar")]
    pub scale_x: f64,
    #[serde(deserialize_with = "crate::numeric::scalar")]
    pub scale_y: f64,
    #[serde(deserialize_with = "crate::numeric::scalar")]
    pub anisotropy: f64,
    #[serde(deserialize_with = "crate::numeric::scalar")]
    pub shear_degrees: f64,
    #[serde(deserialize_with = "crate::numeric::scalar")]
    pub rms_residual_m: f64,
    #[serde(deserialize_with = "crate::numeric::scalar")]
    pub max_residual_m: f64,
    pub points: usize,
    /// Verdadeiro quando escala, ortogonalidade ou resíduo excedem o limite declarado.
    pub deformed: bool,
    pub reasons: Vec<String>,
}

/// Limites usados para declarar a referência deformada.
pub const ANISOTROPY_LIMIT: f64 = 0.01;
pub const SHEAR_LIMIT_DEGREES: f64 = 0.5;

pub fn fit_affine(
    points: &[ControlPoint],
    residual_limit_m: f64,
) -> Result<AffineFit, crate::DomainError> {
    if points.len() < 3 || points.len() > 64 {
        return Err(invalid(
            "A conferência de deformação exige de 3 a 64 pontos de controle.",
        ));
    }
    if !(residual_limit_m.is_finite() && residual_limit_m > 0.0) {
        return Err(invalid("Informe o resíduo admissível em metros."));
    }
    let n = points.len();
    let mut a = DMatrix::<f64>::zeros(2 * n, 6);
    let mut b = DVector::<f64>::zeros(2 * n);
    for (i, p) in points.iter().enumerate() {
        if p.drawing.iter().chain(&p.known_m).any(|v| !v.is_finite()) {
            return Err(invalid("Ponto de controle não finito."));
        }
        a[(2 * i, 0)] = p.drawing[0];
        a[(2 * i, 1)] = p.drawing[1];
        a[(2 * i, 2)] = 1.0;
        a[(2 * i + 1, 3)] = p.drawing[0];
        a[(2 * i + 1, 4)] = p.drawing[1];
        a[(2 * i + 1, 5)] = 1.0;
        b[2 * i] = p.known_m[0];
        b[2 * i + 1] = p.known_m[1];
    }
    let svd = a.clone().svd(true, true);
    if svd
        .singular_values
        .iter()
        .any(|s| *s <= 1e-12 * svd.singular_values[0])
    {
        return Err(invalid(
            "Pontos de controle colineares ou repetidos não determinam a transformação.",
        ));
    }
    let solution = svd
        .solve(&b, 1e-15)
        .map_err(|_| invalid("Ajuste afim sem solução."))?;
    let c: [f64; 6] = std::array::from_fn(|i| solution[i]);
    let residual = &a * &solution - &b;
    let mut squared = 0.0;
    let mut max = 0.0_f64;
    for i in 0..n {
        let r = residual[2 * i].hypot(residual[2 * i + 1]);
        squared += r * r;
        max = max.max(r);
    }
    let rms = (squared / n as f64).sqrt();
    let column_x = [c[0], c[3]];
    let column_y = [c[1], c[4]];
    let scale_x = column_x[0].hypot(column_x[1]);
    let scale_y = column_y[0].hypot(column_y[1]);
    let cosine = (column_x[0] * column_y[0] + column_x[1] * column_y[1]) / (scale_x * scale_y);
    let shear_degrees = cosine.clamp(-1.0, 1.0).asin().to_degrees().abs();
    let anisotropy = (scale_x - scale_y).abs() / scale_x.max(scale_y);
    let determinant = c[0] * c[4] - c[1] * c[3];
    let mut reasons = Vec::new();
    if determinant <= 0.0 {
        reasons.push("A transformação espelha o desenho.".into());
    }
    if anisotropy > ANISOTROPY_LIMIT {
        reasons.push(format!(
            "Escalas diferentes por eixo: {:.4}% acima do limite de 1%.",
            anisotropy * 100.0
        ));
    }
    if shear_degrees > SHEAR_LIMIT_DEGREES {
        reasons.push(format!(
            "Eixos não ortogonais: cisalhamento de {shear_degrees:.3}°."
        ));
    }
    if max > residual_limit_m {
        reasons.push(format!(
            "Resíduo máximo de {max:.4} m acima do admissível de {residual_limit_m:.4} m: deformação não afim ou ponto incorreto."
        ));
    }
    Ok(AffineFit {
        coefficients: c,
        scale_x,
        scale_y,
        anisotropy,
        shear_degrees,
        rms_residual_m: rms,
        max_residual_m: max,
        points: n,
        deformed: !reasons.is_empty(),
        reasons,
    })
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VectorizeOptions {
    /// Pixels com tom abaixo deste valor são considerados traço.
    pub threshold: u8,
    /// Comprimento mínimo de uma proposta, em pixels.
    pub min_length_px: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Proposal {
    /// Extremos em pixels, eixo Y para baixo (linha 0 no topo).
    pub a_px: [f64; 2],
    pub b_px: [f64; 2],
    pub confidence: f64,
    /// Meia espessura da faixa detectada, em pixels.
    pub half_width_px: f64,
}

/// Faixas contínuas de pixels escuros nas direções horizontal e vertical.
pub fn vectorize(
    raster: &Raster,
    options: &VectorizeOptions,
) -> Result<Vec<Proposal>, crate::DomainError> {
    if options.min_length_px < 4 {
        return Err(invalid(
            "O comprimento mínimo da proposta deve ter ao menos 4 pixels.",
        ));
    }
    let (w, h) = (raster.width as usize, raster.height as usize);
    let dark = |x: usize, y: usize| raster.luma[y * w + x] < options.threshold;
    let mut proposals = Vec::new();
    for horizontal in [true, false] {
        let (outer, inner) = if horizontal { (h, w) } else { (w, h) };
        let pixel = |line: usize, pos: usize| {
            if horizontal {
                dark(pos, line)
            } else {
                dark(line, pos)
            }
        };
        // Corridas por linha: (início, fim exclusivo).
        let runs: Vec<Vec<(usize, usize)>> = (0..outer)
            .map(|line| {
                let mut out = Vec::new();
                let mut pos = 0;
                while pos < inner {
                    if pixel(line, pos) {
                        let start = pos;
                        while pos < inner && pixel(line, pos) {
                            pos += 1;
                        }
                        if pos - start >= options.min_length_px as usize {
                            out.push((start, pos));
                        }
                    } else {
                        pos += 1;
                    }
                }
                out
            })
            .collect();
        // Agrupa corridas sobrepostas em linhas adjacentes numa única faixa.
        let mut used: Vec<Vec<bool>> = runs.iter().map(|r| vec![false; r.len()]).collect();
        for line in 0..outer {
            for index in 0..runs[line].len() {
                if used[line][index] {
                    continue;
                }
                used[line][index] = true;
                let (mut start, mut end) = runs[line][index];
                let mut last = line;
                let mut next = line + 1;
                while next < outer {
                    let found = runs[next]
                        .iter()
                        .enumerate()
                        .find(|(k, (s, e))| !used[next][*k] && *s < end && *e > start);
                    let Some((k, (s, e))) = found else { break };
                    used[next][k] = true;
                    start = start.min(*s);
                    end = end.max(*e);
                    last = next;
                    next += 1;
                }
                let thickness = last - line + 1;
                // Faixa mais espessa que um quarto do comprimento não é um traço.
                if thickness * 4 > end - start {
                    continue;
                }
                let mut filled = 0usize;
                for l in line..=last {
                    for p in start..end {
                        if pixel(l, p) {
                            filled += 1;
                        }
                    }
                }
                let confidence = filled as f64 / (thickness * (end - start)) as f64;
                let center = (line + last + 1) as f64 / 2.0;
                let (a, b) = if horizontal {
                    ([start as f64, center], [end as f64, center])
                } else {
                    ([center, start as f64], [center, end as f64])
                };
                if proposals.len() >= MAX_PROPOSALS {
                    return Err(invalid(
                        "A vetorização excede 2 000 propostas; aumente o limiar ou o comprimento mínimo.",
                    ));
                }
                proposals.push(Proposal {
                    a_px: a,
                    b_px: b,
                    confidence,
                    half_width_px: thickness as f64 / 2.0,
                });
            }
        }
    }
    Ok(proposals)
}
