//! PRU-046: lajes maciças dimensionadas por faixas. Os momentos nodais da
//! casca, já suavizados, são girados para os eixos da armadura, passam pela
//! transformação de Wood–Armer e são integrados ao longo de um corte
//! qualquer, com interpolação linear nos dois triângulos de cada
//! quadrilátero da malha; trechos sem casca são aberturas. A armadura vem da média na faixa, nunca
//! do pico nodal, que cresce com o refinamento junto a apoios e cargas
//! pontuais.
use super::concrete::{ConcreteBasis, ULTIMATE, basis, strength_hypotheses};
use super::context::{Context, Step, refused, stop};
use super::{Body, CheckDetail};
use prumo_domain::checks::{SlabInput, SlabLayer, SlabStrip};
use prumo_domain::surfaces::{self, SurfaceKind};
use prumo_mechanics::slab::{RequiredSteel, Strip, provided_area, rotate, utilisation, wood_armer};
use prumo_mechanics::verification::{CheckState, Verification};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Tolerância de alinhamento do corte com a armadura (seno do ângulo).
/// Desvio angular admitido entre o corte e a normal às barras (rad):
/// coordenadas arredondadas ao milímetro em faixas de alguns metros.
const ALIGNMENT: f64 = 1.0e-3;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StripFace {
    /// `+z` ou `-z`.
    pub face: String,
    pub combination: String,
    /// Integral no corte do momento de Wood–Armer da camada (N·m).
    pub design_integral_nm: f64,
    /// Integral no corte do momento normal sem a torção (N·m), para o estudo
    /// de convergência.
    pub normal_integral_nm: f64,
    /// Média na largura de concreto do corte (N·m/m).
    pub mean_nm_per_m: f64,
    /// Maior valor nodal do momento de Wood–Armer no corte e sua abscissa:
    /// informativo, não usado no dimensionamento.
    pub peak_nm_per_m: f64,
    pub peak_at_m: f64,
    pub effective_depth_m: f64,
    pub required: RequiredSteel,
    pub minimum_m2_per_m: f64,
    pub provided_m2_per_m: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EdgeBand {
    /// `inicio` ou `fim` do corte.
    pub end: String,
    pub face: String,
    pub width_m: f64,
    pub combination: String,
    pub mean_nm_per_m: f64,
    pub required: RequiredSteel,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StripResult {
    pub name: String,
    /// Barras que atravessam o corte: `x` ou `y` da armadura.
    pub bars: String,
    pub length_m: f64,
    /// Largura interrompida por aberturas.
    pub interrupted_m: f64,
    pub nodes: usize,
    /// Extremos do corte na borda livre da superfície.
    pub free_ends: Vec<String>,
    pub faces: Vec<StripFace>,
    pub edge_bands: Vec<EdgeBand>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SlabDetail {
    pub basis: ConcreteBasis,
    pub surface: String,
    pub thickness_m: f64,
    pub reinforcement_angle_deg: f64,
    pub strips: Vec<StripResult>,
}

type P2 = [f64; 2];

fn inside(ring: &[P2], p: P2) -> bool {
    let mut c = false;
    for i in 0..ring.len() {
        let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
        if (a[1] > p[1]) != (b[1] > p[1])
            && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0]
        {
            c = !c;
        }
    }
    c
}

fn on_ring(ring: &[P2], p: P2, tol: f64) -> bool {
    (0..ring.len()).any(|i| {
        let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
        let d = [b[0] - a[0], b[1] - a[1]];
        let l2 = d[0] * d[0] + d[1] * d[1];
        let t = (((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1]) / l2).clamp(0.0, 1.0);
        (p[0] - a[0] - t * d[0]).hypot(p[1] - a[1] - t * d[1]) <= tol
    })
}

/// Trecho do corte dentro de um triângulo da malha: os valores nodais
/// suavizados variam linearmente nele (pesos baricêntricos nos extremos).
#[derive(Clone, Copy)]
struct Piece {
    s: [f64; 2],
    nodes: [usize; 3],
    weights: [[f64; 3]; 2],
}

impl Piece {
    fn at(&self, x: f64, values: &[f64]) -> f64 {
        let t = if self.s[1] > self.s[0] {
            (x - self.s[0]) / (self.s[1] - self.s[0])
        } else {
            0.0
        };
        (0..3)
            .map(|i| {
                let w = self.weights[0][i] + t * (self.weights[1][i] - self.weights[0][i]);
                w * values[self.nodes[i]]
            })
            .sum()
    }
}

struct Cut {
    /// Intervalos cobertos pela malha, sem sobreposição, em ordem.
    pieces: Vec<Piece>,
    /// Nós cujos valores entram na integral.
    nodes: Vec<String>,
    interrupted: f64,
    length: f64,
    x_bars: bool,
    free: [bool; 2],
}

impl Cut {
    /// Integral exata (valores lineares por trecho) em `[a, b]`.
    fn integral(&self, values: &[f64], a: f64, b: f64) -> f64 {
        self.pieces
            .iter()
            .map(|p| {
                let (x0, x1) = (p.s[0].max(a), p.s[1].min(b));
                if x1 <= x0 {
                    0.0
                } else {
                    0.5 * (p.at(x0, values) + p.at(x1, values)) * (x1 - x0)
                }
            })
            .sum()
    }
    fn covered(&self, a: f64, b: f64) -> f64 {
        self.pieces
            .iter()
            .map(|p| (p.s[1].min(b) - p.s[0].max(a)).max(0.0))
            .sum()
    }
    /// ∫ f·(s − c) ds, exata com f linear em cada trecho.
    fn first_moment(&self, values: &[f64], c: f64) -> f64 {
        self.pieces
            .iter()
            .map(|p| {
                let (s0, l) = (p.s[0], p.s[1] - p.s[0]);
                let (f0, f1) = (p.at(p.s[0], values), p.at(p.s[1], values));
                l * (f0 * (s0 - c) + 0.5 * (f0 * l + (f1 - f0) * (s0 - c)) + (f1 - f0) * l / 3.0)
            })
            .sum()
    }
    /// Centro dos trechos cobertos.
    fn centre(&self) -> f64 {
        let (mut a, mut m) = (0.0, 0.0);
        for p in &self.pieces {
            let l = p.s[1] - p.s[0];
            a += l;
            m += l * 0.5 * (p.s[0] + p.s[1]);
        }
        m / a
    }
    /// Maior valor nos extremos dos trechos e sua abscissa.
    fn peak(&self, values: &[f64]) -> (f64, f64) {
        let mut best = (0.0, f64::NEG_INFINITY);
        for p in &self.pieces {
            for x in p.s {
                let v = p.at(x, values);
                if v > best.1 {
                    best = (x, v);
                }
            }
        }
        best
    }
}

struct Geometry<'a> {
    region: String,
    frame: &'a surfaces::SurfaceFrame,
    outline: Vec<P2>,
    openings: Vec<Vec<P2>>,
}

/// Um corte sobre arestas da malha passa por dois triângulos: cada
/// intervalo elementar entra uma vez. Devolve os trechos sem sobreposição e
/// os intervalos sem casca.
fn merge(raw: &[Piece], length: f64, tol: f64) -> (Vec<Piece>, Vec<(f64, f64)>) {
    let mut breaks: Vec<f64> = raw.iter().flat_map(|p| p.s).collect();
    breaks.sort_by(f64::total_cmp);
    breaks.dedup_by(|x, y| (*x - *y).abs() <= tol);
    let mut pieces = Vec::new();
    let mut gaps = vec![
        (0.0, breaks.first().copied().unwrap_or(length)),
        (breaks.last().copied().unwrap_or(length), length),
    ];
    for w in breaks.windows(2) {
        let m = 0.5 * (w[0] + w[1]);
        match raw.iter().find(|p| p.s[0] <= m && m <= p.s[1]) {
            Some(p) => {
                let lerp = |x: f64| {
                    let r = if p.s[1] > p.s[0] {
                        (x - p.s[0]) / (p.s[1] - p.s[0])
                    } else {
                        0.0
                    };
                    std::array::from_fn(|i| {
                        p.weights[0][i] + r * (p.weights[1][i] - p.weights[0][i])
                    })
                };
                pieces.push(Piece {
                    s: [w[0], w[1]],
                    nodes: p.nodes,
                    weights: [lerp(w[0]), lerp(w[1])],
                });
            }
            None => gaps.push((w[0], w[1])),
        }
    }
    (pieces, gaps)
}

fn cut(cx: &Context<'_>, g: &Geometry<'_>, strip: &SlabStrip, angle: f64) -> Step<Cut> {
    let (a, b) = (strip.start_m, strip.end_m);
    let length = (b[0] - a[0]).hypot(b[1] - a[1]);
    if length.is_nan() || length < 0.01 {
        return stop(
            CheckState::IncompleteData,
            format!("Faixa '{}': corte com menos de 1 cm.", strip.name),
        );
    }
    let t = [(b[0] - a[0]) / length, (b[1] - a[1]) / length];
    let (xr, yr) = ([angle.cos(), angle.sin()], [-angle.sin(), angle.cos()]);
    let along = |u: P2| (t[0] * u[0] + t[1] * u[1]).abs();
    let x_bars = if along(xr) < ALIGNMENT {
        true
    } else if along(yr) < ALIGNMENT {
        false
    } else {
        return stop(
            CheckState::IncompleteData,
            format!(
                "Faixa '{}': o corte deve ser perpendicular a uma das direções da armadura.",
                strip.name
            ),
        );
    };
    let positions: BTreeMap<&str, [f64; 3]> = cx
        .linear
        .nodes
        .iter()
        .map(|n| (n.id.as_str(), n.position_m))
        .collect();
    let (o, u, v) = (g.frame.origin_m.as_array(), g.frame.u, g.frame.v);
    let local = |p: [f64; 3]| {
        let d = [p[0] - o[0], p[1] - o[1], p[2] - o[2]];
        [
            d[0] * u[0] + d[1] * u[1] + d[2] * u[2],
            d[0] * v[0] + d[1] * v[1] + d[2] * v[2],
        ]
    };
    let mut index: BTreeMap<String, usize> = BTreeMap::new();
    let mut raw: Vec<Piece> = Vec::new();
    let tol = 1.0e-9 * length.max(1.0);
    for shell in cx.linear.shells.iter().filter(|s| s.region == g.region) {
        let mut q = [[0.0; 2]; 4];
        for (k, id) in shell.nodes.iter().enumerate() {
            let Some(p) = positions.get(id.as_str()) else {
                return stop(
                    CheckState::IncompleteData,
                    format!("Nó {id} da casca sem posição."),
                );
            };
            q[k] = local(*p);
        }
        for tri in [[0usize, 1, 2], [0, 2, 3]] {
            let p = tri.map(|i| q[i]);
            let det = (p[1][0] - p[0][0]) * (p[2][1] - p[0][1])
                - (p[2][0] - p[0][0]) * (p[1][1] - p[0][1]);
            if det.abs() <= f64::MIN_POSITIVE {
                continue;
            }
            // λ(s) = α + β·s para cada vértice.
            let bary = |x: P2| {
                let l1 = ((x[0] - p[0][0]) * (p[2][1] - p[0][1])
                    - (p[2][0] - p[0][0]) * (x[1] - p[0][1]))
                    / det;
                let l2 = ((p[1][0] - p[0][0]) * (x[1] - p[0][1])
                    - (x[0] - p[0][0]) * (p[1][1] - p[0][1]))
                    / det;
                [1.0 - l1 - l2, l1, l2]
            };
            let l0 = bary(a);
            let l1 = bary([a[0] + t[0], a[1] + t[1]]);
            let (mut lo, mut hi) = (0.0_f64, length);
            for i in 0..3 {
                let (alpha, beta) = (l0[i], l1[i] - l0[i]);
                if beta.abs() <= 1.0e-14 {
                    if alpha < -1.0e-12 {
                        hi = lo - 1.0;
                    }
                } else if beta > 0.0 {
                    lo = lo.max(-alpha / beta);
                } else {
                    hi = hi.min(-alpha / beta);
                }
            }
            if hi - lo <= tol {
                continue;
            }
            let point = |x: f64| [a[0] + x * t[0], a[1] + x * t[1]];
            let nodes = tri.map(|i| {
                let n = index.len();
                *index.entry(shell.nodes[i].clone()).or_insert(n)
            });
            raw.push(Piece {
                s: [lo, hi],
                nodes,
                weights: [bary(point(lo)), bary(point(hi))],
            });
        }
    }
    if raw.is_empty() {
        return stop(
            CheckState::IncompleteData,
            format!(
                "Faixa '{}': o corte não atravessa a malha da superfície.",
                strip.name
            ),
        );
    }
    let (pieces, gaps) = merge(&raw, length, tol);
    let mut interrupted = 0.0;
    for (x0, x1) in gaps {
        if x1 - x0 <= tol {
            continue;
        }
        let m = 0.5 * (x0 + x1);
        let p = [a[0] + m * t[0], a[1] + m * t[1]];
        if !inside(&g.outline, p) {
            return stop(
                CheckState::IncompleteData,
                format!("Faixa '{}': o corte sai da superfície.", strip.name),
            );
        }
        if g.openings.iter().any(|o| inside(o, p)) {
            interrupted += x1 - x0;
        } else {
            return stop(
                CheckState::IncompleteData,
                format!(
                    "Faixa '{}': trecho de {:.3} m sem casca fora das aberturas.",
                    strip.name,
                    x1 - x0
                ),
            );
        }
    }
    let rings: Vec<&Vec<P2>> = std::iter::once(&g.outline).chain(&g.openings).collect();
    let free = [a, b].map(|p| {
        rings
            .iter()
            .any(|r| on_ring(r, p, 1.0e-6 * length.max(1.0)))
    });
    let mut nodes = vec![String::new(); index.len()];
    for (id, k) in index {
        nodes[k] = id;
    }
    Ok(Cut {
        pieces,
        nodes,
        interrupted,
        length,
        x_bars,
        free,
    })
}

fn layer(c: &SlabInput, positive: bool, x_bars: bool) -> &SlabLayer {
    let l = &c.layers;
    match (positive, x_bars) {
        (true, true) => &l.positive_z_x,
        (true, false) => &l.positive_z_y,
        (false, true) => &l.negative_z_x,
        (false, false) => &l.negative_z_y,
    }
}

/// Registro da superfície verificada: laje maciça ou balanço, ou parede
/// (`panel`), nunca nervurada ou grelha.
pub(super) fn record(
    cx: &Context<'_>,
    id: uuid::Uuid,
    panel: bool,
) -> Step<surfaces::SurfaceRecord> {
    let Some(object) = cx.project.objects.iter().find(|o| o.id == id) else {
        return stop(CheckState::IncompleteData, "Superfície inexistente.");
    };
    let record = match surfaces::metadata(object) {
        Ok(Some(r)) => r,
        _ => return stop(CheckState::IncompleteData, "O objeto não é uma superfície."),
    };
    let spec = &record.surface;
    match spec.kind {
        SurfaceKind::SolidSlab {} | SurfaceKind::Cantilever {} if !panel => {}
        SurfaceKind::Panel {} if panel => {}
        SurfaceKind::Ribbed { .. } | SurfaceKind::Grillage { .. } => {
            return stop(
                CheckState::OutOfDomain,
                format!(
                    "Superfície '{}': laje nervurada ou grelha. O modelo de placa equivalente não está qualificado; capa e nervuras não são somadas numa casca maciça (rigidez duplicada). Nenhuma armadura é calculada.",
                    spec.name
                ),
            );
        }
        _ => {
            return stop(
                CheckState::OutOfDomain,
                format!(
                    "Superfície '{}': a verificação pede {}.",
                    spec.name,
                    if panel {
                        "parede ou painel"
                    } else {
                        "laje maciça ou balanço"
                    }
                ),
            );
        }
    }
    if record.region.is_none() {
        return stop(
            CheckState::IncompleteData,
            "Superfície sem região analítica.",
        );
    }
    Ok(record)
}

/// Registro de laje maciça, balanço ou parede; o segundo valor diz se é
/// parede (PRU-053).
pub(super) fn solid_record(
    cx: &Context<'_>,
    id: uuid::Uuid,
) -> Step<(surfaces::SurfaceRecord, bool)> {
    let panel = cx
        .project
        .objects
        .iter()
        .find(|o| o.id == id)
        .and_then(|o| surfaces::metadata(o).ok().flatten())
        .is_some_and(|r| matches!(r.surface.kind, SurfaceKind::Panel {}));
    Ok((record(cx, id, panel)?, panel))
}

fn geometry(record: &surfaces::SurfaceRecord) -> Geometry<'_> {
    let spec = &record.surface;
    Geometry {
        region: record
            .region
            .as_ref()
            .map(|r| r.id.to_string())
            .unwrap_or_default(),
        frame: &spec.frame,
        outline: spec.outline.iter().map(|p| [p.x_m, p.y_m]).collect(),
        openings: spec
            .openings
            .iter()
            .map(|o| o.outline.iter().map(|p| [p.x_m, p.y_m]).collect())
            .collect(),
    }
}

/// Médias de Wood–Armer de uma faixa, por combinação, nas faces +z e −z,
/// na direção das barras cortadas (PRU-048 usa as mesmas da PRU-046).
pub(super) struct StripMeans {
    pub surface: String,
    pub thickness_m: f64,
    pub x_bars: bool,
    /// Largura de concreto do corte (comprimento menos aberturas).
    pub width_m: f64,
    pub means: [Vec<f64>; 2],
    /// Comprimento do corte e extremos sobre borda livre (PRU-053).
    pub length_m: f64,
    pub free: [bool; 2],
    /// Faixa de borda declarada em cada extremo livre, calculada como na
    /// verificação de laje (PRU-053).
    pub bands: [Option<BandMeans>; 2],
}

/// Médias de Wood–Armer na faixa de borda de um extremo livre.
pub(super) struct BandMeans {
    /// Trecho do corte, desde o início (m).
    pub from_m: f64,
    pub to_m: f64,
    /// Largura de concreto da faixa.
    pub width_m: f64,
    pub means: [Vec<f64>; 2],
}

pub(super) fn strip_means(
    cx: &Context<'_>,
    surface_id: uuid::Uuid,
    angle_deg: f64,
    strip: &SlabStrip,
    responses: &[super::context::Response],
) -> Step<StripMeans> {
    let record = record(cx, surface_id, false)?;
    let g = geometry(&record);
    let angle = angle_deg.to_radians();
    let k = cut(cx, &g, strip, angle)?;
    let width = k.length - k.interrupted;
    let mut means = [Vec::new(), Vec::new()];
    let mut bands: [Option<BandMeans>; 2] = [None, None];
    for (end, band) in bands.iter_mut().enumerate() {
        let Some(b) = strip.edge_band_m.filter(|b| k.free[end] && *b < width) else {
            continue;
        };
        let (from_m, to_m) = if end == 0 {
            (0.0, b)
        } else {
            (k.length - b, k.length)
        };
        let solid = k.covered(from_m, to_m);
        if solid > 0.0 {
            *band = Some(BandMeans {
                from_m,
                to_m,
                width_m: solid,
                means: [Vec::new(), Vec::new()],
            });
        }
    }
    for r in responses {
        for (face, positive) in [(0, true), (1, false)] {
            let mut design = Vec::with_capacity(k.nodes.len());
            for n in &k.nodes {
                let Some(v) = r.shells.get(&(g.region.clone(), n.clone())) else {
                    return stop(
                        CheckState::IncompleteData,
                        format!("Nó {n} do corte sem resultado de casca."),
                    );
                };
                let w = wood_armer(rotate([v[3], v[4], v[5]], angle));
                let f = if positive { w.positive_z } else { w.negative_z };
                design.push(if k.x_bars { f.x } else { f.y });
            }
            means[face].push(k.integral(&design, 0.0, k.length) / width);
            for band in bands.iter_mut().flatten() {
                band.means[face].push(k.integral(&design, band.from_m, band.to_m) / band.width_m);
            }
        }
    }
    Ok(StripMeans {
        surface: record.surface.name.clone(),
        thickness_m: record.surface.thickness_m,
        x_bars: k.x_bars,
        width_m: width,
        means,
        length_m: k.length,
        free: k.free,
        bands,
    })
}

/// Resultantes de um corte de parede (PRU-049), por combinação, com o
/// corte na direção de `strip` e as forças que atravessam o corte.
pub(super) struct WallCut {
    pub surface: String,
    pub thickness_m: f64,
    pub length_m: f64,
    pub centre_m: f64,
    /// Trechos de concreto ao longo do corte (m, desde o início).
    pub solid: Vec<[f64; 2]>,
    /// Extremos do corte sobre o contorno ou a borda de uma abertura.
    pub ends_on_edge: [bool; 2],
    /// Direção do corte e normal da parede em coordenadas globais.
    pub direction: [f64; 3],
    pub normal: [f64; 3],
    /// [N (tração +), V no plano, M no plano em torno do centro (positivo
    /// alonga o lado de s crescente), M fora do plano (alonga a face +z),
    /// V fora do plano].
    pub resultants: Vec<[f64; 5]>,
}

pub(super) fn wall_cut(
    cx: &Context<'_>,
    surface_id: uuid::Uuid,
    strip: &SlabStrip,
    responses: &[super::context::Response],
) -> Step<WallCut> {
    let record = record(cx, surface_id, true)?;
    let g = geometry(&record);
    let k = cut(cx, &g, strip, 0.0)?;
    let centre = k.centre();
    let mut resultants = Vec::new();
    for r in responses {
        let mut columns: [Vec<f64>; 5] = Default::default();
        for n in &k.nodes {
            let Some(v) = r.shells.get(&(g.region.clone(), n.clone())) else {
                return stop(
                    CheckState::IncompleteData,
                    format!("Nó {n} do corte sem resultado de casca."),
                );
            };
            // Corte ao longo de v: atravessam-no nx, mx e qx; ao longo de u,
            // ny, my e qy.
            let (normal, moment, shear) = if k.x_bars {
                (v[0], v[3], v[6])
            } else {
                (v[1], v[4], v[7])
            };
            for (c, x) in columns
                .iter_mut()
                .zip([normal, v[2], normal, moment, shear])
            {
                c.push(x);
            }
        }
        resultants.push([
            k.integral(&columns[0], 0.0, k.length),
            k.integral(&columns[1], 0.0, k.length),
            k.first_moment(&columns[2], centre),
            k.integral(&columns[3], 0.0, k.length),
            k.integral(&columns[4], 0.0, k.length),
        ]);
    }
    let (u, v) = (g.frame.u, g.frame.v);
    let t = if k.x_bars { [0.0, 1.0] } else { [1.0, 0.0] };
    let direction = [0, 1, 2].map(|i| t[0] * u[i] + t[1] * v[i]);
    let normal = [
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    ];
    Ok(WallCut {
        ends_on_edge: k.free,
        direction,
        normal,
        surface: record.surface.name.clone(),
        thickness_m: record.surface.thickness_m,
        length_m: k.length,
        centre_m: centre,
        solid: k.pieces.iter().fold(Vec::<[f64; 2]>::new(), |mut out, p| {
            match out.last_mut() {
                Some(last) if p.s[0] <= last[1] + 1.0e-9 * k.length => last[1] = p.s[1],
                _ => out.push(p.s),
            }
            out
        }),
        resultants,
    })
}

pub(super) fn run(cx: &Context<'_>, c: &SlabInput) -> Step<Body> {
    let (input, basis) = basis(cx, c.concrete_id)?;
    cx.requires(c.rule_id, &ULTIMATE, "de estado limite último")?;
    if cx.second_order.is_some() {
        return stop(
            CheckState::OutOfDomain,
            "Segunda ordem não se aplica às cascas; use a análise linear para as lajes.",
        );
    }
    let record = record(cx, c.surface_id, false)?;
    let spec = &record.surface;
    let g = geometry(&record);
    let h = spec.thickness_m;
    let angle = c.reinforcement_angle_deg.to_radians();
    let combined = cx.responses(c.rule_id, false)?;
    let mut verifications = Vec::new();
    let mut strips = Vec::new();
    for strip in &c.strips {
        cx.alive()?;
        let k = cut(cx, &g, strip, angle)?;
        let element = format!("{} / {}", spec.name, strip.name);
        let bars = if k.x_bars { "x" } else { "y" };
        let pick = |m: [f64; 3], positive: bool| {
            let w = wood_armer(m);
            let f = if positive { w.positive_z } else { w.negative_z };
            if k.x_bars { f.x } else { f.y }
        };
        let mut faces = Vec::new();
        let mut bands = Vec::new();
        let width = k.length - k.interrupted;
        for positive in [true, false] {
            let face = if positive { "+z" } else { "-z" };
            let lay = layer(c, positive, k.x_bars);
            // Governante: maior média entre as combinações.
            let mut best: Option<(usize, Vec<f64>, Vec<f64>)> = None;
            let mut best_mean = f64::NEG_INFINITY;
            for (i, r) in combined.responses.iter().enumerate() {
                let mut design = Vec::with_capacity(k.nodes.len());
                let mut normal = Vec::with_capacity(k.nodes.len());
                for n in &k.nodes {
                    let Some(v) = r.shells.get(&(g.region.clone(), n.clone())) else {
                        return stop(
                            CheckState::IncompleteData,
                            format!("Nó {n} do corte sem resultado de casca."),
                        );
                    };
                    let m = rotate([v[3], v[4], v[5]], angle);
                    design.push(pick(m, positive));
                    let mn = if k.x_bars { m[0] } else { m[1] };
                    normal.push(if positive { mn } else { -mn });
                }
                let mean = k.integral(&design, 0.0, k.length) / width;
                if mean > best_mean {
                    best_mean = mean;
                    best = Some((i, design, normal));
                }
            }
            let Some((i, design, normal)) = best else {
                return stop(CheckState::IncompleteData, "Regra sem combinações.");
            };
            let combination = combined.usage.combinations[i].id.clone();
            let required = prumo_mechanics::slab::required_steel(
                best_mean.max(0.0),
                h,
                lay.effective_depth_m,
                &input.concrete,
                &input.steel,
            )
            .map_err(|e| refused(&e))?;
            let (peak_at, peak) = k.peak(&design);
            let minimum = c.minimum_steel_ratio.value * h;
            let provided = lay
                .provided
                .map(|b| provided_area(b.diameter_m, b.spacing_m));
            let name = |what: &str| format!("{what} {bars} face {face}");
            match lay.provided {
                None => verifications.push(Verification::blocked(
                    &name("armadura"),
                    &element,
                    &combination,
                    CheckState::IncompleteData,
                    format!(
                        "Barras não escolhidas: necessário {:.3} cm²/m para {:.3} kN·m/m e mínimo {:.3} cm²/m.",
                        required.area_m2_per_m * 1e4,
                        best_mean / 1e3,
                        minimum * 1e4
                    ),
                )),
                Some(b) => {
                    let area = provided_area(b.diameter_m, b.spacing_m);
                    let strip_kind = Strip::Solid { thickness_m: h };
                    if best_mean > 0.0 {
                        match utilisation(
                            strip_kind,
                            best_mean,
                            lay.effective_depth_m,
                            area,
                            &input.concrete,
                            &input.steel,
                        ) {
                            Ok((u, ratio)) => {
                                let mut v = Verification::at_most(
                                    &name("flexão"),
                                    &element,
                                    &combination,
                                    best_mean,
                                    best_mean / u,
                                    "N·m/m",
                                    "média na faixa do momento de Wood–Armer, seção de 1 m com as barras adotadas",
                                );
                                v.utilisation = Some(u);
                                verifications.push(v);
                                if let Some(ratio) = ratio {
                                    verifications.push(
                                        Verification::at_most(
                                            &name("x/d"),
                                            &element,
                                            &combination,
                                            ratio,
                                            c.maximum_neutral_axis.value,
                                            "",
                                            "linha neutra no estado limite último com as barras adotadas",
                                        )
                                        .by(&c.maximum_neutral_axis),
                                    );
                                }
                            }
                            Err(e) => return Err(refused(&e)),
                        }
                    }
                    verifications.push(
                        Verification::at_least(
                            &name("armadura mínima"),
                            &element,
                            "",
                            area,
                            minimum,
                            "m²/m",
                            "taxa mínima sobre a espessura bruta",
                        )
                        .by(&c.minimum_steel_ratio),
                    );
                    verifications.push(
                        Verification::at_most(
                            &name("espaçamento"),
                            &element,
                            "",
                            b.spacing_m,
                            c.maximum_spacing_m.value,
                            "m",
                            "espaçamento das barras adotadas",
                        )
                        .by(&c.maximum_spacing_m),
                    );
                }
            }
            if required.concrete_limited {
                verifications.push(Verification::blocked(
                    &name("resistência do concreto"),
                    &element,
                    &combination,
                    CheckState::DoesNotSatisfy,
                    "Nenhuma área de aço resiste à média na faixa: o concreto comprimido limita. Aumente a espessura.",
                ));
            }
            // Borda livre: a torção se concentra junto à borda; a faixa de
            // borda declarada é verificada à parte, com a mesma camada.
            for (end, free) in ["inicio", "fim"].iter().zip(k.free) {
                if !free {
                    continue;
                }
                let Some(b) = strip.edge_band_m.filter(|b| *b < width) else {
                    verifications.push(Verification::blocked(
                        &name("faixa de borda"),
                        &element,
                        "",
                        CheckState::IncompleteData,
                        format!("O {end} do corte está na borda livre; declare a largura da faixa de borda (menor que a do corte) para verificá-la à parte."),
                    ));
                    continue;
                };
                let (a0, a1) = if *end == "inicio" {
                    (0.0, b)
                } else {
                    (k.length - b, k.length)
                };
                let mut band_best = (f64::NEG_INFINITY, 0usize);
                for (i, r) in combined.responses.iter().enumerate() {
                    let values: Vec<f64> = k
                        .nodes
                        .iter()
                        .map(|n| {
                            r.shells
                                .get(&(g.region.clone(), n.clone()))
                                .map_or(0.0, |v| pick(rotate([v[3], v[4], v[5]], angle), positive))
                        })
                        .collect();
                    let solid_width = k.covered(a0, a1);
                    if solid_width <= 0.0 {
                        continue;
                    }
                    let mean = k.integral(&values, a0, a1) / solid_width;
                    if mean > band_best.0 {
                        band_best = (mean, i);
                    }
                }
                if band_best.0 == f64::NEG_INFINITY {
                    verifications.push(Verification::blocked(
                        &name(&format!("faixa de borda ({end})")),
                        &element,
                        "",
                        CheckState::IncompleteData,
                        "A faixa de borda cai inteira numa abertura; reveja a posição do corte.",
                    ));
                    continue;
                }
                let combination = combined.usage.combinations[band_best.1].id.clone();
                let mean = band_best.0.max(0.0);
                let band_required = prumo_mechanics::slab::required_steel(
                    mean,
                    h,
                    lay.effective_depth_m,
                    &input.concrete,
                    &input.steel,
                )
                .map_err(|e| refused(&e))?;
                if let Some(area) = provided {
                    verifications.push(Verification::at_least(
                        &name(&format!("faixa de borda ({end})")),
                        &element,
                        &combination,
                        area,
                        band_required.area_m2_per_m,
                        "m²/m",
                        "média do momento de Wood–Armer na faixa de borda",
                    ));
                }
                if band_required.concrete_limited {
                    verifications.push(Verification::blocked(
                        &name(&format!("resistência do concreto na faixa de borda ({end})")),
                        &element,
                        &combination,
                        CheckState::DoesNotSatisfy,
                        "O momento da faixa de borda passa do que o concreto resiste com x/d no limite.",
                    ));
                }
                bands.push(EdgeBand {
                    end: (*end).into(),
                    face: face.into(),
                    width_m: b,
                    combination,
                    mean_nm_per_m: mean,
                    required: band_required,
                });
            }
            // Abertura no corte: as barras interrompidas vão para os lados.
            if k.interrupted > 0.0 {
                let per_m = provided.unwrap_or(required.area_m2_per_m.max(minimum));
                let need = per_m * k.interrupted / 2.0;
                match strip.opening_trimmer_m2 {
                    Some(t) => verifications.push(Verification::at_least(
                        &name("reforço de abertura"),
                        &element,
                        "",
                        t,
                        need,
                        "m²",
                        "metade das barras interrompidas pela abertura em cada lado",
                    )),
                    None => verifications.push(Verification::blocked(
                        &name("reforço de abertura"),
                        &element,
                        "",
                        CheckState::IncompleteData,
                        format!(
                            "O corte atravessa {:.3} m de abertura; declare o reforço de cada lado (necessário {:.3} cm²).",
                            k.interrupted,
                            need * 1e4
                        ),
                    )),
                }
            }
            faces.push(StripFace {
                face: face.into(),
                combination,
                design_integral_nm: k.integral(&design, 0.0, k.length),
                normal_integral_nm: k.integral(&normal, 0.0, k.length),
                mean_nm_per_m: best_mean,
                peak_nm_per_m: peak,
                peak_at_m: peak_at,
                effective_depth_m: lay.effective_depth_m,
                required,
                minimum_m2_per_m: minimum,
                provided_m2_per_m: provided,
            });
        }
        strips.push(StripResult {
            name: strip.name.clone(),
            bars: bars.into(),
            length_m: k.length,
            interrupted_m: k.interrupted,
            nodes: k.nodes.len(),
            free_ends: ["inicio", "fim"]
                .iter()
                .zip(k.free)
                .filter(|(_, f)| *f)
                .map(|(e, _)| (*e).to_string())
                .collect(),
            faces,
            edge_bands: bands,
        });
    }
    let mut hypotheses = strength_hypotheses(&basis);
    hypotheses.extend([
        format!(
            "Armadura em x a {:.3}° do eixo local x da superfície, y perpendicular; momentos girados como tensor: mx' = mx·c² + my·s² + 2·mxy·s·c, my' = mx·s² + my·c² − 2·mxy·s·c, mxy' = (my − mx)·s·c + mxy·(c² − s²).",
            c.reinforcement_angle_deg
        ),
        "Wood–Armer (Wood, 1968; Armer, 1968): por face, m* = m + |mxy| em cada direção; direção com valor negativo vai a zero e a outra recebe mxy²/|m|. Método publicado da teoria das placas, não valor de norma.".into(),
        "Armadura pela média do momento de Wood–Armer ao longo do corte (integral trapezoidal dos valores nodais suavizados da casca); o pico nodal é só informativo e não entra no dimensionamento.".into(),
        "Seção de 1 m com a camada na altura útil declarada, concreto sem tração; a armadura necessária menor que 0,785 cm²/m é relatada como esse piso.".into(),
        "Não incluídos: cortante e punção, fissuração e flecha, ancoragem e decalagem, lajes nervuradas e grelhas (modelo equivalente não qualificado).".into(),
    ]);
    Ok(Body {
        verifications,
        hypotheses,
        rules: vec![combined.usage.clone()],
        detail: CheckDetail::Slab(Box::new(SlabDetail {
            basis,
            surface: spec.name.clone(),
            thickness_m: h,
            reinforcement_angle_deg: c.reinforcement_angle_deg,
            strips,
        })),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn piece(s: [f64; 2], nodes: [usize; 3]) -> Piece {
        Piece {
            s,
            nodes,
            weights: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        }
    }

    #[test]
    fn a_cut_along_a_mesh_edge_is_counted_once_and_gaps_are_kept() {
        // Dois triângulos vizinhos dão o mesmo trecho [0, 1] (corte sobre a
        // aresta comum); depois um vão [1, 1,5] e um trecho [1,5, 2].
        let raw = [
            piece([0.0, 1.0], [0, 1, 2]),
            piece([0.0, 1.0], [0, 1, 3]),
            piece([1.5, 2.0], [4, 5, 6]),
        ];
        let (pieces, gaps) = merge(&raw, 2.0, 1e-9);
        let cut = Cut {
            pieces,
            nodes: vec![String::new(); 7],
            interrupted: 0.5,
            length: 2.0,
            x_bars: true,
            free: [false; 2],
        };
        let values = [2.0, 4.0, 0.0, 0.0, 1.0, 1.0, 0.0];
        // [0, 1]: de 2 a 4, integral 3; [1,5, 2]: de 1 a 1, integral 0,5.
        assert!((cut.integral(&values, 0.0, 2.0) - 3.5).abs() < 1e-12);
        assert!((cut.covered(0.0, 2.0) - 1.5).abs() < 1e-12);
        assert!(
            gaps.iter()
                .any(|g| (g.0 - 1.0).abs() < 1e-12 && (g.1 - 1.5).abs() < 1e-12)
        );
        // Restrita a [0,5, 1,75]: 0,5·(3 + 4) + 0,25·1.
        assert!((cut.integral(&values, 0.5, 1.75) - 2.0).abs() < 1e-12);
        assert_eq!(cut.peak(&values), (1.0, 4.0));
        // Momento estático à mão em torno de c = 0,5: [0, 1] com f = 2 + 2s,
        // ∫(2s² + s − 1) ds = 1/6; [1,5, 2] com f = 1: ∫(s − 0,5) ds = 0,625.
        assert!((cut.first_moment(&values, 0.5) - (1.0 / 6.0 + 0.625)).abs() < 1e-12);
        // Centro: (1·0,5 + 0,5·1,75)/1,5.
        assert!((cut.centre() - (0.5 + 0.875) / 1.5).abs() < 1e-12);
    }
}
