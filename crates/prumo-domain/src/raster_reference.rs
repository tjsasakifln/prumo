//! PRU-017: referências raster (PNG, JPEG ou imagem de PDF), conferência de
//! deformação por pontos de controle e vetorização assistida.
//!
//! A vetorização propõe primeiro segmentos horizontais e verticais a partir de
//! faixas escuras contínuas. Os pixels restantes formam componentes conexos;
//! cada componente estreito vira um segmento inclinado ajustado por componentes
//! principais, e um componente curvo vira um arco ajustado por mínimos
//! quadrados, representado por cordas. Componentes que não são traço reto nem
//! arco ficam contados como não vetorizados, sem proposta inventada. Cada
//! proposta traz confiança e diferença geométrica na unidade do desenho.
//! Propostas nunca viram peças sem conferência. A conferência por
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
    decode_raster(bytes, image::ImageFormat::Png)
}

pub fn decode_jpeg(bytes: &[u8]) -> Result<Raster, crate::DomainError> {
    decode_raster(bytes, image::ImageFormat::Jpeg)
}

/// Reconhece PNG ou JPEG pela assinatura do arquivo, sem confiar na extensão.
pub fn decode_image(bytes: &[u8]) -> Result<Raster, crate::DomainError> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        decode_png(bytes)
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        decode_jpeg(bytes)
    } else {
        Err(invalid(
            "Somente imagens PNG ou JPEG são aceitas neste perfil.",
        ))
    }
}

fn decode_raster(bytes: &[u8], format: image::ImageFormat) -> Result<Raster, crate::DomainError> {
    let label = if format == image::ImageFormat::Png {
        "PNG"
    } else {
        "JPEG"
    };
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(512 * 1024 * 1024);
    limits.max_image_width = Some(20_000);
    limits.max_image_height = Some(20_000);
    reader.limits(limits);
    let decoded = reader
        .decode()
        .map_err(|e| invalid(format!("{label} recusado: {e}")))?;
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

/// Forma reconhecida de uma proposta de vetorização.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProposalShape {
    /// Faixa horizontal ou vertical; confiança é a fração de pixels escuros da faixa.
    #[default]
    Orthogonal,
    /// Segmento inclinado; confiança é a fração do comprimento ocupada por pixels
    /// escuros. Ângulo medido no desenho, eixo Y para cima, de 0 a 180 graus.
    Inclined {
        #[serde(deserialize_with = "crate::numeric::scalar")]
        angle_degrees: f64,
    },
    /// Trecho reto de uma polilinha com cantos; confiança e ângulo como no
    /// segmento inclinado. Trechos vizinhos terminam no mesmo canto.
    PolylineSegment {
        /// Índice da polilinha na vetorização; trechos da mesma polilinha partilham o índice.
        polyline: u32,
        segment: u32,
        segments: u32,
        #[serde(deserialize_with = "crate::numeric::scalar")]
        angle_degrees: f64,
    },
    /// Corda de um arco; confiança é a fração do ângulo varrido ocupada por pixels escuros.
    ArcChord {
        /// Índice do arco na vetorização; cordas do mesmo arco partilham o índice.
        arc: u32,
        chord: u32,
        chords: u32,
        /// Raio do arco: em pixels na vetorização, na unidade do desenho no registro.
        #[serde(deserialize_with = "crate::numeric::scalar")]
        radius: f64,
        #[serde(deserialize_with = "crate::numeric::scalar")]
        sweep_degrees: f64,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Proposal {
    /// Extremos em pixels, eixo Y para baixo (linha 0 no topo).
    pub a_px: [f64; 2],
    pub b_px: [f64; 2],
    pub confidence: f64,
    /// Maior afastamento entre os pixels do traço e a proposta, em pixels.
    pub half_width_px: f64,
    pub shape: ProposalShape,
}

/// Resultado da vetorização: propostas e componentes não reconhecidos.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Vectorization {
    pub proposals: Vec<Proposal>,
    /// Componentes escuros com extensão suficiente que não são traço reto nem arco.
    pub unrecognized: usize,
}

/// Fração mínima de pixels escuros para aceitar uma faixa ortogonal; faixas
/// menos cheias (traços inclinados rasos) seguem para o ajuste inclinado.
pub const ORTHOGONAL_MIN_FILL: f64 = 0.5;
/// Afastamento admissível entre corda e arco, em pixels.
pub const CHORD_SAGITTA_PX: f64 = 0.5;
/// Afastamento máximo admissível dos pixels ao círculo ajustado, em pixels.
pub const ARC_RESIDUAL_PX: f64 = 2.5;
const MAX_ARC_CHORDS: u32 = 64;
/// Fração mínima dos pixels do componente explicada pelos trechos de uma polilinha.
pub const POLYLINE_MIN_COVERAGE: f64 = 0.9;
/// Folga, em pixels, do afastamento ao eixo além da meia largura do traço.
pub const POLYLINE_STRAIGHTNESS_PX: f64 = 0.75;
const MAX_POLYLINE_SEGMENTS: usize = 32;
const MAX_POLYLINE_PIXELS: usize = 60_000;

/// Componentes 8-conexos dos índices elegíveis de uma grade w x h, em ordem de varredura.
fn components(w: usize, h: usize, eligible: impl Fn(usize) -> bool) -> Vec<Vec<usize>> {
    let mut seen = vec![false; w * h];
    let mut out = Vec::new();
    let mut stack = Vec::new();
    for start in 0..w * h {
        if seen[start] || !eligible(start) {
            continue;
        }
        let mut pixels = Vec::new();
        seen[start] = true;
        stack.push(start);
        while let Some(i) = stack.pop() {
            pixels.push(i);
            let (x, y) = ((i % w) as i64, (i / w) as i64);
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let (nx, ny) = (x + dx, y + dy);
                    if nx < 0 || ny < 0 || nx >= w as i64 || ny >= h as i64 {
                        continue;
                    }
                    let j = ny as usize * w + nx as usize;
                    if !seen[j] && eligible(j) {
                        seen[j] = true;
                        stack.push(j);
                    }
                }
            }
        }
        pixels.sort_unstable();
        out.push(pixels);
    }
    out
}

fn centres(indices: &[usize], w: usize, offset: [usize; 2]) -> Vec<[f64; 2]> {
    indices
        .iter()
        .map(|i| {
            [
                (offset[0] + i % w) as f64 + 0.5,
                (offset[1] + i / w) as f64 + 0.5,
            ]
        })
        .collect()
}

fn extent(pixels: &[[f64; 2]]) -> f64 {
    let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
    for p in pixels {
        for k in 0..2 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    (hi[0] - lo[0] + 1.0).max(hi[1] - lo[1] + 1.0)
}

/// Menor ângulo varrido para reconhecer um arco, em graus.
pub const MIN_ARC_SWEEP_DEGREES: f64 = 20.0;

/// Propostas ortogonais, inclinadas e em arco, componente por componente.
///
/// Cada componente escuro é primeiro testado como arco. Se não for arco, as
/// faixas horizontais e verticais do componente viram propostas ortogonais e
/// os pixels restantes são ajustados como segmentos inclinados ou arcos.
pub fn vectorize(
    raster: &Raster,
    options: &VectorizeOptions,
) -> Result<Vectorization, crate::DomainError> {
    if options.min_length_px < 4 {
        return Err(invalid(
            "O comprimento mínimo da proposta deve ter ao menos 4 pixels.",
        ));
    }
    let (w, h) = (raster.width as usize, raster.height as usize);
    let min_length = f64::from(options.min_length_px);
    let image_size = w.max(h) as f64;
    let mut result = Vectorization::default();
    let mut arcs = 0u32;
    let mut polylines = 0u32;
    let push = |result: &mut Vectorization, proposals: Vec<Proposal>| {
        if result.proposals.len() + proposals.len() > MAX_PROPOSALS {
            return Err(invalid(
                "A vetorização excede 2 000 propostas; aumente o limiar ou o comprimento mínimo.",
            ));
        }
        result.proposals.extend(proposals);
        Ok(())
    };
    for component in components(w, h, |i| raster.luma[i] < options.threshold) {
        let pixels = centres(&component, w, [0, 0]);
        if extent(&pixels) < min_length {
            continue;
        }
        if let Some(arc) = fit_arc(&pixels, options, arcs, image_size) {
            arcs += 1;
            push(&mut result, arc)?;
            continue;
        }
        // Faixas ortogonais dentro do retângulo envolvente do componente.
        let (x0, y0) = (
            component.iter().map(|i| i % w).min().unwrap_or(0),
            component.iter().map(|i| i / w).min().unwrap_or(0),
        );
        let (x1, y1) = (
            component.iter().map(|i| i % w).max().unwrap_or(0),
            component.iter().map(|i| i / w).max().unwrap_or(0),
        );
        let (bw, bh) = (x1 - x0 + 1, y1 - y0 + 1);
        let mut mask = vec![false; bw * bh];
        for i in &component {
            mask[(i / w - y0) * bw + (i % w - x0)] = true;
        }
        let (mut orthogonal, covered) =
            vectorize_orthogonal(bw, bh, |x, y| mask[y * bw + x], options.min_length_px);
        for proposal in &mut orthogonal {
            for point in [&mut proposal.a_px, &mut proposal.b_px] {
                point[0] += x0 as f64;
                point[1] += y0 as f64;
            }
        }
        push(&mut result, orthogonal)?;
        for rest in components(bw, bh, |i| mask[i] && !covered[i]) {
            let pixels = centres(&rest, bw, [x0, y0]);
            if extent(&pixels) < min_length {
                continue;
            }
            match fit_inclined(&pixels, options)
                .or_else(|| fit_arc(&pixels, options, arcs, image_size).inspect(|_| arcs += 1))
                .or_else(|| fit_polyline(&pixels, options, polylines).inspect(|_| polylines += 1))
            {
                Some(proposals) => push(&mut result, proposals)?,
                None => result.unrecognized += 1,
            }
        }
    }
    Ok(result)
}

fn principal_axes(pixels: &[[f64; 2]]) -> ([f64; 2], [f64; 2]) {
    let n = pixels.len() as f64;
    let mean = [
        pixels.iter().map(|p| p[0]).sum::<f64>() / n,
        pixels.iter().map(|p| p[1]).sum::<f64>() / n,
    ];
    let (mut sxx, mut sxy, mut syy) = (0.0, 0.0, 0.0);
    for p in pixels {
        let (dx, dy) = (p[0] - mean[0], p[1] - mean[1]);
        sxx += dx * dx;
        sxy += dx * dy;
        syy += dy * dy;
    }
    let angle = 0.5 * (2.0 * sxy).atan2(sxx - syy);
    (mean, [angle.cos(), angle.sin()])
}

/// Segmento inclinado: componente estreito ao longo do eixo principal.
fn fit_inclined(pixels: &[[f64; 2]], options: &VectorizeOptions) -> Option<Vec<Proposal>> {
    let (mean, u) = principal_axes(pixels);
    let normal = [-u[1], u[0]];
    let (mut t_min, mut t_max, mut d_max) = (f64::MAX, f64::MIN, 0.0_f64);
    for p in pixels {
        let (dx, dy) = (p[0] - mean[0], p[1] - mean[1]);
        let t = dx * u[0] + dy * u[1];
        t_min = t_min.min(t);
        t_max = t_max.max(t);
        d_max = d_max.max((dx * normal[0] + dy * normal[1]).abs());
    }
    // As bordas do pixel estendem o traço meio pixel além dos centros extremos.
    let half_width = d_max + 0.5;
    let length = t_max - t_min + 1.0;
    if length < f64::from(options.min_length_px) || 2.0 * half_width * 4.0 > length {
        return None;
    }
    let bins = length.ceil() as usize;
    let mut occupied = vec![false; bins];
    for p in pixels {
        let t = (p[0] - mean[0]) * u[0] + (p[1] - mean[1]) * u[1] - t_min;
        occupied[(t.floor() as usize).min(bins - 1)] = true;
    }
    let confidence = occupied.iter().filter(|o| **o).count() as f64 / bins as f64;
    let at = |t: f64| [mean[0] + u[0] * t, mean[1] + u[1] * t];
    // Ângulo no desenho, eixo Y para cima, em [0, 180).
    let angle_degrees = (-u[1]).atan2(u[0]).to_degrees().rem_euclid(180.0);
    Some(vec![Proposal {
        a_px: at(t_min - 0.5),
        b_px: at(t_max + 0.5),
        confidence,
        half_width_px: half_width,
        shape: ProposalShape::Inclined { angle_degrees },
    }])
}

/// Espessura típica do traço: mediana, entre os pixels, da menor corrida
/// horizontal ou vertical que passa pelo pixel.
fn stroke_thickness(pixels: &[[f64; 2]]) -> f64 {
    let (mut x0, mut y0, mut x1, mut y1) = (i64::MAX, i64::MAX, i64::MIN, i64::MIN);
    let cells: Vec<[i64; 2]> = pixels
        .iter()
        .map(|p| [p[0].floor() as i64, p[1].floor() as i64])
        .collect();
    for c in &cells {
        x0 = x0.min(c[0]);
        y0 = y0.min(c[1]);
        x1 = x1.max(c[0]);
        y1 = y1.max(c[1]);
    }
    let (w, h) = ((x1 - x0 + 1) as usize, (y1 - y0 + 1) as usize);
    let mut mask = vec![false; w * h];
    for c in &cells {
        mask[(c[1] - y0) as usize * w + (c[0] - x0) as usize] = true;
    }
    let run = |x: usize, y: usize, dx: usize, dy: usize| {
        let mut n = 1usize;
        let (mut cx, mut cy) = (x, y);
        while cx + dx < w && cy + dy < h && mask[(cy + dy) * w + cx + dx] {
            cx += dx;
            cy += dy;
            n += 1;
        }
        let (mut cx, mut cy) = (x, y);
        while cx >= dx && cy >= dy && mask[(cy - dy) * w + cx - dx] {
            cx -= dx;
            cy -= dy;
            n += 1;
        }
        n
    };
    let mut runs: Vec<usize> = cells
        .iter()
        .map(|c| {
            let (x, y) = ((c[0] - x0) as usize, (c[1] - y0) as usize);
            run(x, y, 1, 0).min(run(x, y, 0, 1))
        })
        .collect();
    runs.sort_unstable();
    runs[runs.len() / 2] as f64
}

/// Trecho reto extraído de uma polilinha, antes do acerto dos cantos.
struct Stretch {
    a: [f64; 2],
    b: [f64; 2],
    confidence: f64,
    half_width: f64,
}

/// Reta dominante entre os pixels restantes, por votação de ângulo e distância
/// (passo de 1 grau e 1 pixel). Retorna a normal e a distância à origem.
fn dominant_line(pixels: &[[f64; 2]], active: &[bool]) -> Option<([f64; 2], f64)> {
    let mut reach = 0.0_f64;
    for (p, on) in pixels.iter().zip(active) {
        if *on {
            reach = reach.max(p[0].hypot(p[1]));
        }
    }
    let bins = 2 * (reach.ceil() as usize) + 3;
    let mut best: Option<(u32, usize, usize)> = None;
    let mut votes = vec![0u32; bins];
    for degree in 0..180usize {
        let angle = (degree as f64).to_radians();
        let normal = [angle.cos(), angle.sin()];
        votes.fill(0);
        for (p, on) in pixels.iter().zip(active) {
            if *on {
                let rho = p[0] * normal[0] + p[1] * normal[1];
                votes[(rho + reach + 1.0).floor() as usize] += 1;
            }
        }
        // Dois compartimentos vizinhos: a reta raramente cai no centro de um só.
        for bin in 0..bins - 1 {
            let count = votes[bin] + votes[bin + 1];
            if best.is_none_or(|(most, _, _)| count > most) {
                best = Some((count, degree, bin));
            }
        }
    }
    let (count, degree, bin) = best?;
    if count == 0 {
        return None;
    }
    let angle = (degree as f64).to_radians();
    Some(([angle.cos(), angle.sin()], bin as f64 + 1.0 - reach - 1.0))
}

/// Maior corrida contígua, ao longo da reta, dos pixels ativos dentro da faixa.
fn longest_run(
    pixels: &[[f64; 2]],
    active: &[bool],
    normal: [f64; 2],
    rho: f64,
    tolerance: f64,
) -> Vec<usize> {
    let along = [-normal[1], normal[0]];
    let mut band: Vec<(f64, usize)> = pixels
        .iter()
        .enumerate()
        .filter(|(i, p)| {
            active[*i] && (p[0] * normal[0] + p[1] * normal[1] - rho).abs() <= tolerance
        })
        .map(|(i, p)| (p[0] * along[0] + p[1] * along[1], i))
        .collect();
    band.sort_by(|x, y| x.0.total_cmp(&y.0));
    let (mut best, mut start) = (0..0, 0);
    for end in 1..=band.len() {
        if end == band.len() || band[end].0 - band[end - 1].0 > 2.5 {
            if band[end - 1].0 - band[start].0
                > band[best.clone()]
                    .last()
                    .map_or(-1.0, |l| l.0 - band[best.start].0)
            {
                best = start..end;
            }
            start = end;
        }
    }
    band[best].iter().map(|(_, i)| *i).collect()
}

/// Polilinha com cantos: trechos retos extraídos um a um pela reta dominante.
///
/// Só é aceita se cada trecho for estreito diante do próprio comprimento e se
/// os trechos explicarem quase todos os pixels do componente. Caso contrário
/// nada é proposto e o componente segue contado como não vetorizado.
fn fit_polyline(
    pixels: &[[f64; 2]],
    options: &VectorizeOptions,
    index: u32,
) -> Option<Vec<Proposal>> {
    if pixels.len() < 8 || pixels.len() > MAX_POLYLINE_PIXELS {
        return None;
    }
    let min_length = f64::from(options.min_length_px);
    let thickness = stroke_thickness(pixels);
    let tolerance = thickness / 2.0 + 1.5;
    let mut active = vec![true; pixels.len()];
    let mut stretches: Vec<Stretch> = Vec::new();
    while stretches.len() < MAX_POLYLINE_SEGMENTS {
        let Some((normal, rho)) = dominant_line(pixels, &active) else {
            break;
        };
        let run = longest_run(pixels, &active, normal, rho, tolerance);
        if run.len() < 2 {
            break;
        }
        // Reajuste pelo eixo principal da corrida e nova coleta na faixa reajustada.
        let subset: Vec<[f64; 2]> = run.iter().map(|i| pixels[*i]).collect();
        let (mean, u) = principal_axes(&subset);
        let refined = [-u[1], u[0]];
        let refined_rho = mean[0] * refined[0] + mean[1] * refined[1];
        let run = longest_run(pixels, &active, refined, refined_rho, tolerance);
        let offsets: Vec<(f64, f64)> = run
            .iter()
            .map(|i| {
                let (dx, dy) = (pixels[*i][0] - mean[0], pixels[*i][1] - mean[1]);
                (
                    dx * u[0] + dy * u[1],
                    (dx * refined[0] + dy * refined[1]).abs(),
                )
            })
            .collect();
        let t_min = offsets.iter().map(|o| o.0).fold(f64::MAX, f64::min);
        let t_max = offsets.iter().map(|o| o.0).fold(f64::MIN, f64::max);
        let length = t_max - t_min + 1.0;
        // Perto dos extremos a faixa inclui pixels do trecho vizinho, que o canto explica.
        let trim = if length > 6.0 * tolerance {
            2.0 * tolerance
        } else {
            0.0
        };
        let d_max = offsets
            .iter()
            .filter(|o| o.0 >= t_min + trim && o.0 <= t_max - trim)
            .map(|o| o.1)
            .fold(0.0_f64, f64::max);
        let half_width = d_max + 0.5;
        // Largura média do traço: pixels por unidade de comprimento. Um trecho
        // reto não se afasta do eixo mais que meia largura; uma curva, sim.
        let width = run.len() as f64 / length;
        if run.is_empty()
            || length < min_length
            || 8.0 * half_width > length
            || d_max > width / 2.0 + POLYLINE_STRAIGHTNESS_PX
        {
            break;
        }
        let bins = length.ceil() as usize;
        let mut occupied = vec![false; bins];
        for i in &run {
            let t = (pixels[*i][0] - mean[0]) * u[0] + (pixels[*i][1] - mean[1]) * u[1] - t_min;
            occupied[(t.floor() as usize).min(bins - 1)] = true;
            active[*i] = false;
        }
        let at = |t: f64| [mean[0] + u[0] * t, mean[1] + u[1] * t];
        stretches.push(Stretch {
            a: at(t_min - 0.5),
            b: at(t_max + 0.5),
            confidence: occupied.iter().filter(|o| **o).count() as f64 / bins as f64,
            half_width,
        });
    }
    // Pixels de canto pertencem aos dois trechos; o segundo trecho os recebe aqui.
    let explained = pixels
        .iter()
        .zip(&active)
        .filter(|(p, on)| {
            !**on
                || stretches
                    .iter()
                    .any(|s| distance_to_segment(**p, s.a, s.b) <= tolerance)
        })
        .count();
    if stretches.len() < 2 || (explained as f64) < POLYLINE_MIN_COVERAGE * pixels.len() as f64 {
        return None;
    }
    // Cantos: extremos de trechos vizinhos passam ao cruzamento das duas retas.
    let snap = 2.0 * tolerance + 2.0;
    for i in 0..stretches.len() {
        for j in i + 1..stretches.len() {
            let Some(corner) = intersection(&stretches[i], &stretches[j]) else {
                continue;
            };
            let near = |p: [f64; 2]| (p[0] - corner[0]).hypot(p[1] - corner[1]) <= snap;
            for first in [true, false] {
                for second in [true, false] {
                    let p = if first {
                        stretches[i].a
                    } else {
                        stretches[i].b
                    };
                    let q = if second {
                        stretches[j].a
                    } else {
                        stretches[j].b
                    };
                    if near(p) && near(q) {
                        *(if first {
                            &mut stretches[i].a
                        } else {
                            &mut stretches[i].b
                        }) = corner;
                        *(if second {
                            &mut stretches[j].a
                        } else {
                            &mut stretches[j].b
                        }) = corner;
                    }
                }
            }
        }
    }
    let segments = stretches.len() as u32;
    Some(
        stretches
            .into_iter()
            .enumerate()
            .map(|(segment, s)| Proposal {
                a_px: s.a,
                b_px: s.b,
                confidence: s.confidence,
                half_width_px: s.half_width,
                shape: ProposalShape::PolylineSegment {
                    polyline: index,
                    segment: segment as u32,
                    segments,
                    // Ângulo no desenho, eixo Y para cima, em [0, 180).
                    angle_degrees: (-(s.b[1] - s.a[1]))
                        .atan2(s.b[0] - s.a[0])
                        .to_degrees()
                        .rem_euclid(180.0),
                },
            })
            .collect(),
    )
}

fn distance_to_segment(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
    (p[0] - a[0] - t * dx).hypot(p[1] - a[1] - t * dy)
}

/// Cruzamento das retas de dois trechos; nenhum se forem quase paralelas.
fn intersection(first: &Stretch, second: &Stretch) -> Option<[f64; 2]> {
    let d1 = [first.b[0] - first.a[0], first.b[1] - first.a[1]];
    let d2 = [second.b[0] - second.a[0], second.b[1] - second.a[1]];
    let cross = d1[0] * d2[1] - d1[1] * d2[0];
    // Abaixo de cerca de 10 graus o cruzamento é mal condicionado.
    if cross.abs() < 0.17 * d1[0].hypot(d1[1]) * d2[0].hypot(d2[1]) {
        return None;
    }
    let t = ((second.a[0] - first.a[0]) * d2[1] - (second.a[1] - first.a[1]) * d2[0]) / cross;
    Some([first.a[0] + d1[0] * t, first.a[1] + d1[1] * t])
}

/// Arco por ajuste algébrico de círculo, aceito se a faixa for estreita diante do raio.
fn fit_arc(
    pixels: &[[f64; 2]],
    options: &VectorizeOptions,
    index: u32,
    image_size: f64,
) -> Option<Vec<Proposal>> {
    if pixels.len() < 8 {
        return None;
    }
    let (mean, _) = principal_axes(pixels);
    let n = pixels.len();
    let mut a = DMatrix::<f64>::zeros(n, 3);
    let mut b = DVector::<f64>::zeros(n);
    for (i, p) in pixels.iter().enumerate() {
        let (x, y) = (p[0] - mean[0], p[1] - mean[1]);
        a[(i, 0)] = x;
        a[(i, 1)] = y;
        a[(i, 2)] = 1.0;
        b[i] = -(x * x + y * y);
    }
    let solution = a.svd(true, true).solve(&b, 1e-12).ok()?;
    let (cx, cy) = (-solution[0] / 2.0, -solution[1] / 2.0);
    let r2 = cx * cx + cy * cy - solution[2];
    if !(r2.is_finite() && r2 > 0.0) {
        return None;
    }
    let radius = r2.sqrt();
    if radius > 10.0 * image_size {
        return None;
    }
    let mut residual = 0.0_f64;
    let mut angles: Vec<f64> = pixels
        .iter()
        .map(|p| {
            let (x, y) = (p[0] - mean[0] - cx, p[1] - mean[1] - cy);
            residual = residual.max((x.hypot(y) - radius).abs());
            y.atan2(x)
        })
        .collect();
    // Faixa estreita: o afastamento máximo ao círculo é limitado em pixels e
    // em fração do raio, para que um contorno poligonal não vire arco.
    if residual > ARC_RESIDUAL_PX.max(0.04 * radius) {
        return None;
    }
    let half_width = residual + 0.5;
    angles.sort_by(f64::total_cmp);
    // O maior intervalo sem pixels separa o fim do começo do arco.
    let tau = std::f64::consts::TAU;
    let mut gap = angles[0] + tau - angles[angles.len() - 1];
    let mut start = angles[0];
    for pair in angles.windows(2) {
        if pair[1] - pair[0] > gap {
            gap = pair[1] - pair[0];
            start = pair[1];
        }
    }
    let pixel_angle = 1.0 / radius;
    let closed = gap <= 2.0 * pixel_angle;
    let sweep = if closed { tau } else { tau - gap + pixel_angle };
    let start = if closed {
        angles[0]
    } else {
        start - 0.5 * pixel_angle
    };
    if radius * sweep < f64::from(options.min_length_px)
        || 2.0 * half_width * 4.0 > radius * sweep
        || sweep.to_degrees() < MIN_ARC_SWEEP_DEGREES
    {
        return None;
    }
    let bins = ((radius * sweep).ceil() as usize).max(1);
    let mut occupied = vec![false; bins];
    for angle in &angles {
        let t = (angle - start).rem_euclid(tau);
        if t <= sweep {
            occupied[((t / sweep * bins as f64) as usize).min(bins - 1)] = true;
        }
    }
    let confidence = occupied.iter().filter(|o| **o).count() as f64 / bins as f64;
    let max_step = 2.0 * (1.0 - (CHORD_SAGITTA_PX / radius).min(1.0)).acos();
    let chords =
        ((sweep / max_step).ceil() as u32).clamp(if closed { 3 } else { 1 }, MAX_ARC_CHORDS);
    let step = sweep / f64::from(chords);
    let sagitta = radius * (1.0 - (step / 2.0).cos());
    let center = [mean[0] + cx, mean[1] + cy];
    let point = |angle: f64| {
        [
            center[0] + radius * angle.cos(),
            center[1] + radius * angle.sin(),
        ]
    };
    Some(
        (0..chords)
            .map(|k| Proposal {
                a_px: point(start + step * f64::from(k)),
                b_px: point(start + step * f64::from(k + 1)),
                confidence,
                half_width_px: half_width + sagitta,
                shape: ProposalShape::ArcChord {
                    arc: index,
                    chord: k,
                    chords,
                    radius,
                    sweep_degrees: sweep.to_degrees(),
                },
            })
            .collect(),
    )
}

/// Faixas contínuas de pixels escuros nas direções horizontal e vertical.
/// Devolve as propostas e a máscara dos pixels que elas cobrem.
fn vectorize_orthogonal(
    w: usize,
    h: usize,
    dark: impl Fn(usize, usize) -> bool,
    min_length_px: u32,
) -> (Vec<Proposal>, Vec<bool>) {
    let mut proposals = Vec::new();
    let mut covered = vec![false; w * h];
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
                        if pos - start >= min_length_px as usize {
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
                if confidence < ORTHOGONAL_MIN_FILL {
                    continue;
                }
                for l in line..=last {
                    for p in start..end {
                        let index = if horizontal { l * w + p } else { p * w + l };
                        covered[index] = true;
                    }
                }
                let center = (line + last + 1) as f64 / 2.0;
                let (a, b) = if horizontal {
                    ([start as f64, center], [end as f64, center])
                } else {
                    ([center, start as f64], [center, end as f64])
                };
                proposals.push(Proposal {
                    a_px: a,
                    b_px: b,
                    confidence,
                    half_width_px: thickness as f64 / 2.0,
                    shape: ProposalShape::Orthogonal,
                });
            }
        }
    }
    (proposals, covered)
}
