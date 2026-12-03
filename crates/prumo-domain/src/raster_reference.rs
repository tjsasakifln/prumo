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
