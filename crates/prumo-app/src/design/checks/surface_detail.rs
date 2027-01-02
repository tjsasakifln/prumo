//! PRU-053: detalhamento por barras reais de lajes maciças, balanços,
//! paredes e lances de escada analisados com cascas. Cada conjunto declara
//! bitola, espaçamento e uma região convexa no plano da superfície; as
//! barras são geradas ali, recortadas pelo contorno e pelas aberturas, e
//! todas as verificações, quantitativos e desenhos saem dessas barras:
//! flexão e x/d nas faixas (e nas faixas de borda) com a área que as barras
//! desenvolvem no corte, espaçamento, taxa mínima e cobrimento, reposição
//! das barras interrompidas por abertura, armadura de punção vinculada à
//! verificação que a exige e posicionada em volta do pilar, continuidade e
//! correspondência de faces nas arestas comuns entre superfícies e
//! legibilidade dos rótulos.
use super::beam_detail::{centroid, escape, inside};
use super::concrete::{ConcreteBasis, ULTIMATE, basis, strength_hypotheses};
use super::context::{Context, Step, refused, stop};
use super::slab::{solid_record, strip_means};
use super::{Body, CheckDetail};
use prumo_domain::checks::{
    BarDirection, BarSetRole, CheckKind, DetailSurface, MemberEnd, SurfaceDetailingInput,
    SurfaceFace,
};
use prumo_mechanics::slab::{Strip, utilisation};
use prumo_mechanics::verification::{CheckState, Verification};
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;
use std::fmt::Write as _;
use uuid::Uuid;

type P2 = [f64; 2];
type P3 = [f64; 3];

/// Distância abaixo da qual dois pontos de superfícies diferentes estão na
/// mesma aresta (m): coordenadas arredondadas ao milímetro.
const SHARED: f64 = 1.0e-3;
/// Limite de barras geradas por verificação.
const MAX_BARS: usize = 100_000;
const EPS: f64 = 1.0e-9;
/// Menor seno entre a barra e a borda usado para descontar o cobrimento na
/// ponta; abaixo disso a barra corre quase paralela à borda e o cobrimento
/// lateral é que decide.
const MIN_SINE: f64 = 0.05;
/// Pontos por volta do perímetro de uma linha de conectores.
const SAMPLES: usize = 4000;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct SurfaceBar {
    pub mark: String,
    pub set: String,
    pub surface: String,
    /// Extremos no plano da superfície (m).
    pub start_m: P2,
    pub end_m: P2,
    /// Trecho reto nesta superfície.
    pub length_m: f64,
    /// Comprimento de corte da barra inteira, com os trechos dobrados nas
    /// outras superfícies.
    pub cut_length_m: f64,
    /// Dobras da barra inteira.
    pub bends: usize,
    pub diameter_m: f64,
    /// Massa do trecho desta superfície.
    pub mass_kg: f64,
}

/// Marca da lista de barras: bitola, comprimento de corte e dobras iguais.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct SurfaceMark {
    pub mark: String,
    pub diameter_m: f64,
    pub cut_length_m: f64,
    pub bends: usize,
    pub quantity: usize,
    pub mass_kg: f64,
}

/// Linha de barras principais que a abertura interrompe.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct InterruptedBar {
    pub set: String,
    /// Posição da linha, medida na direção perpendicular às barras (m).
    pub offset_m: f64,
    pub diameter_m: f64,
    /// Índices em `bars` das barras dos dois lados da abertura.
    pub pieces: Vec<usize>,
}

/// Relatório de impacto de uma abertura numa camada (face e direção).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct OpeningImpact {
    pub surface: String,
    pub opening: String,
    pub face: SurfaceFace,
    pub direction: BarDirection,
    pub interrupted: Vec<InterruptedBar>,
    pub interrupted_area_m2: f64,
    /// Barras de reforço desta abertura ao lado dela e ancoradas além dela.
    pub replaced_area_m2: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct PunchingSetReport {
    pub name: String,
    pub check_id: Uuid,
    pub mark: String,
    pub quantity: usize,
    pub cut_length_m: f64,
    pub diameter_m: f64,
    pub mass_kg: f64,
    /// Centro do pilar no plano da superfície (m).
    pub column_m: P2,
    /// Posição de cada conector, linha por linha (m).
    pub studs_m: Vec<P2>,
}

/// Comparação de uma faixa (ou faixa de borda) com as barras do corte.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct FlexureReport {
    pub surface: String,
    pub strip: String,
    /// "corte" ou "faixa de borda (inicio)" / "faixa de borda (fim)".
    pub part: String,
    pub face: SurfaceFace,
    pub direction: BarDirection,
    pub combination: String,
    pub mean_nm_per_m: f64,
    pub width_m: f64,
    pub provided_m2_per_m: f64,
    pub effective_depth_m: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct SurfaceLabel {
    pub set: String,
    pub text: String,
    /// Centro da caixa de texto no plano da superfície (m).
    pub position_m: P2,
    /// Largura e altura da caixa (m).
    pub size_m: P2,
    /// Afastado da posição inicial.
    pub moved: bool,
}

/// Desenho de uma camada: contorno, aberturas, barras, conectores e
/// rótulos.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct LayerDrawing {
    pub surface: String,
    pub face: SurfaceFace,
    pub direction: BarDirection,
    pub labels: Vec<SurfaceLabel>,
    pub svg: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct SurfaceDetailingDetail {
    pub basis: ConcreteBasis,
    pub bars: Vec<SurfaceBar>,
    pub marks: Vec<SurfaceMark>,
    pub punching: Vec<PunchingSetReport>,
    pub total_mass_kg: f64,
    pub openings: Vec<OpeningImpact>,
    pub flexure: Vec<FlexureReport>,
    pub drawings: Vec<LayerDrawing>,
}

struct Surface<'a> {
    input: &'a DetailSurface,
    name: String,
    panel: bool,
    thickness: f64,
    angle: f64,
    origin: P3,
    u: P3,
    v: P3,
    normal: P3,
    outline: Vec<P2>,
    openings: Vec<(String, Vec<P2>)>,
    /// Lados do contorno sobre a aresta de outra superfície da lista.
    shared: Vec<bool>,
}

impl Surface<'_> {
    fn at(&self, p: P2) -> P3 {
        std::array::from_fn(|i| self.origin[i] + p[0] * self.u[i] + p[1] * self.v[i])
    }
    /// Coordenadas no plano e distância ao plano.
    fn local(&self, p: P3) -> (P2, f64) {
        let d = sub3(p, self.origin);
        (
            [dot3(d, self.u), dot3(d, self.v)],
            dot3(d, self.normal).abs(),
        )
    }
    /// Direção das barras e direção em que as linhas se repetem.
    fn axes(&self, direction: BarDirection) -> (P2, P2) {
        let (c, s) = (self.angle.cos(), self.angle.sin());
        match direction {
            BarDirection::X => ([c, s], [-s, c]),
            BarDirection::Y => ([-s, c], [c, s]),
        }
    }
    fn edges(&self) -> Vec<[P3; 2]> {
        let n = self.outline.len();
        (0..n)
            .map(|i| [self.at(self.outline[i]), self.at(self.outline[(i + 1) % n])])
            .collect()
    }
    /// Lados do contorno livres e das aberturas, no plano.
    fn free_edges(&self) -> Vec<[P2; 2]> {
        let n = self.outline.len();
        let mut out: Vec<[P2; 2]> = (0..n)
            .filter(|&i| !self.shared[i])
            .map(|i| [self.outline[i], self.outline[(i + 1) % n]])
            .collect();
        for (_, o) in &self.openings {
            out.extend((0..o.len()).map(|i| [o[i], o[(i + 1) % o.len()]]));
        }
        out
    }
    fn boundary(&self) -> Vec<[P2; 2]> {
        let mut out = Vec::new();
        for r in std::iter::once(&self.outline).chain(self.openings.iter().map(|x| &x.1)) {
            out.extend((0..r.len()).map(|i| [r[i], r[(i + 1) % r.len()]]));
        }
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum End {
    Region,
    Outline,
    Opening,
}

/// Trecho sólido de uma linha: abscissas, fronteira em cada ponta e seno
/// do ângulo entre a linha e a borda em cada ponta.
type Span = ([f64; 2], [End; 2], [f64; 2]);

/// Barra gerada.
struct Generated {
    set: usize,
    offset: f64,
    /// Abscissas ao longo da direção das barras, depois do cobrimento.
    t: [f64; 2],
    points: [P2; 2],
    /// Superfície vizinha quando a ponta está numa aresta comum.
    shared: [Option<usize>; 2],
    /// Superfície em cujo interior a ponta cai (encontro em T).
    tee: [Option<usize>; 2],
    /// Comprimento da barra que continua cada ponta na superfície vizinha.
    extension: [f64; 2],
}

impl Generated {
    fn length(&self) -> f64 {
        self.t[1] - self.t[0]
    }
}

fn members(bars: &[Generated], k: usize) -> impl Iterator<Item = &Generated> {
    bars.iter().filter(move |b| b.set == k)
}

fn root(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

fn dot(a: P2, b: P2) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

fn cross(a: P2, b: P2) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}

fn dot3(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn sub3(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross3(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn unit3(a: P3) -> P3 {
    let l = dot3(a, a).sqrt();
    if l > 0.0 { a.map(|x| x / l) } else { a }
}

fn area(d: f64) -> f64 {
    PI * d * d / 4.0
}

fn distance3(p: P3, [a, b]: [P3; 2]) -> f64 {
    let d = sub3(b, a);
    let l2 = dot3(d, d);
    let t = if l2 > 0.0 {
        (dot3(sub3(p, a), d) / l2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let q = sub3(sub3(p, a), d.map(|x| x * t));
    dot3(q, q).sqrt()
}

fn point_segment(p: P2, [a, b]: [P2; 2]) -> f64 {
    let d = [b[0] - a[0], b[1] - a[1]];
    let l2 = dot(d, d);
    let t = if l2 > 0.0 {
        (dot([p[0] - a[0], p[1] - a[1]], d) / l2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (p[0] - a[0] - t * d[0]).hypot(p[1] - a[1] - t * d[1])
}

fn crosses(p: [P2; 2], q: [P2; 2]) -> bool {
    let side = |a: P2, b: P2, c: P2| cross([b[0] - a[0], b[1] - a[1]], [c[0] - a[0], c[1] - a[1]]);
    let (d1, d2) = (side(q[0], q[1], p[0]), side(q[0], q[1], p[1]));
    let (d3, d4) = (side(p[0], p[1], q[0]), side(p[0], p[1], q[1]));
    ((d1 > 0.0) != (d2 > 0.0)) && ((d3 > 0.0) != (d4 > 0.0))
}

/// Distância entre dois segmentos no plano.
fn segment_segment(p: [P2; 2], q: [P2; 2]) -> f64 {
    if crosses(p, q) {
        return 0.0;
    }
    point_segment(p[0], q)
        .min(point_segment(p[1], q))
        .min(point_segment(q[0], p))
        .min(point_segment(q[1], p))
}

fn range(ring: &[P2], axis: P2) -> (f64, f64) {
    ring.iter()
        .map(|p| dot(*p, axis))
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), x| {
            (l.min(x), h.max(x))
        })
}

fn face_text(f: SurfaceFace) -> &'static str {
    match f {
        SurfaceFace::Positive => "+z",
        SurfaceFace::Negative => "-z",
    }
}

fn face_sign(f: SurfaceFace) -> f64 {
    match f {
        SurfaceFace::Positive => 1.0,
        SurfaceFace::Negative => -1.0,
    }
}

fn direction_text(d: BarDirection) -> &'static str {
    match d {
        BarDirection::X => "x",
        BarDirection::Y => "y",
    }
}

/// Número com até duas casas e vírgula, sem zeros à direita: 12,5; 6,3; 10.
fn decimal(x: f64) -> String {
    let s = format!("{x:.2}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    s.replace('.', ",")
}

/// Trechos da linha `n·p = offset` dentro da região, dentro do contorno e
/// fora das aberturas, com o tipo de fronteira e o seno do ângulo com a
/// borda em cada ponta; e as aberturas que interrompem a linha dentro da
/// região. Uma linha que só tangencia uma abertura (sobre a borda dela,
/// em cima ou embaixo) não é interrompida: as duas bordas são tratadas
/// igualmente.
fn clip(s: &Surface<'_>, region: &[P2], t: P2, n: P2, offset: f64) -> (Vec<Span>, Vec<usize>) {
    let active: Vec<usize> = (0..s.openings.len())
        .filter(|&j| {
            let (lo, hi) = range(&s.openings[j].1, n);
            offset > lo + EPS && offset < hi - EPS
        })
        .collect();
    let mut events: Vec<(f64, End, f64)> = Vec::new();
    let mut crossings = |ring: &[P2], kind: End| {
        for i in 0..ring.len() {
            let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
            let (an, bn) = (dot(a, n) - offset, dot(b, n) - offset);
            if (an > 0.0) != (bn > 0.0) {
                let r = an / (an - bn);
                let q = [a[0] + r * (b[0] - a[0]), a[1] + r * (b[1] - a[1])];
                let e = [b[0] - a[0], b[1] - a[1]];
                let sine = cross(t, e).abs() / e[0].hypot(e[1]);
                events.push((dot(q, t), kind, sine));
            }
        }
    };
    crossings(region, End::Region);
    crossings(&s.outline, End::Outline);
    for &j in &active {
        crossings(&s.openings[j].1, End::Opening);
    }
    events.sort_by(|a, b| a.0.total_cmp(&b.0));
    // Fronteiras coincidentes: a abertura e o contorno pedem cobrimento,
    // a região não.
    let rank = |e: End| match e {
        End::Region => 0,
        End::Outline => 1,
        End::Opening => 2,
    };
    let mut marks: Vec<(f64, End, f64)> = Vec::new();
    for e in events {
        match marks.last_mut() {
            Some(last) if (e.0 - last.0).abs() <= EPS => {
                if rank(e.1) > rank(last.1) {
                    last.1 = e.1;
                    last.2 = e.2;
                }
            }
            _ => marks.push(e),
        }
    }
    let point = |x: f64| [n[0] * offset + t[0] * x, n[1] * offset + t[1] * x];
    let mut solid: Vec<Span> = Vec::new();
    let mut cut: Vec<usize> = Vec::new();
    for w in marks.windows(2) {
        let m = point(0.5 * (w[0].0 + w[1].0));
        if !(inside(region, m) && inside(&s.outline, m)) {
            continue;
        }
        if let Some(&j) = active.iter().find(|&&j| inside(&s.openings[j].1, m)) {
            if !cut.contains(&j) {
                cut.push(j);
            }
            continue;
        }
        match solid.last_mut() {
            Some(last) if (last.0[1] - w[0].0).abs() <= EPS => {
                last.0[1] = w[1].0;
                last.1[1] = w[1].1;
                last.2[1] = w[1].2;
            }
            _ => solid.push(([w[0].0, w[1].0], [w[0].1, w[1].1], [w[0].2, w[1].2])),
        }
    }
    (solid, cut)
}

/// Ponto a uma distância `d` do retângulo `size` centrado em `centre`, a
/// `s` metros do início do perímetro (lado +x, de baixo para cima, no
/// sentido anti-horário).
fn around(centre: P2, size: [f64; 2], d: f64, s: f64) -> P2 {
    let (hx, hy) = (size[0] / 2.0, size[1] / 2.0);
    let arc = PI * d / 2.0;
    let pieces = [2.0 * hy, arc, 2.0 * hx, arc, 2.0 * hy, arc, 2.0 * hx, arc];
    let total: f64 = pieces.iter().sum();
    let mut s = s.rem_euclid(total);
    let corner = |k: usize, a: f64| -> P2 {
        let (sx, sy) = [(1.0, 1.0), (-1.0, 1.0), (-1.0, -1.0), (1.0, -1.0)][k];
        let angle = (k as f64 + a) * PI / 2.0;
        [
            centre[0] + sx * hx + d * angle.cos(),
            centre[1] + sy * hy + d * angle.sin(),
        ]
    };
    for (i, l) in pieces.iter().enumerate() {
        if s <= *l || i == 7 {
            let f = if *l > 0.0 { (s / l).min(1.0) } else { 0.0 };
            return match i {
                0 => [centre[0] + hx + d, centre[1] - hy + s],
                2 => [centre[0] + hx - s, centre[1] + hy + d],
                4 => [centre[0] - hx - d, centre[1] + hy - s],
                6 => [centre[0] - hx + s, centre[1] - hy - d],
                _ => corner(i / 2, f),
            };
        }
        s -= l;
    }
    centre
}

fn resist_name(what: &str, direction: BarDirection, face: SurfaceFace) -> String {
    format!(
        "{what} {} face {}",
        direction_text(direction),
        face_text(face)
    )
}

#[allow(clippy::too_many_lines)]
pub(super) fn run(cx: &Context<'_>, c: &SurfaceDetailingInput) -> Step<Body> {
    let (input, basis) = basis(cx, c.concrete_id)?;
    cx.requires(c.rule_id, &ULTIMATE, "de estado limite último")?;
    let cover = input.durability.nominal_cover_m.value;
    let fyd = basis.steel_design_pa;
    let lb = |d: f64| d / 4.0 * fyd / c.bond_strength_pa.value;
    let mut surfaces: Vec<Surface> = Vec::new();
    for x in &c.surfaces {
        let (record, panel) = solid_record(cx, x.surface_id)?;
        let spec = &record.surface;
        surfaces.push(Surface {
            input: x,
            name: spec.name.clone(),
            panel,
            thickness: spec.thickness_m,
            angle: x.reinforcement_angle_deg.to_radians(),
            origin: spec.frame.origin_m.as_array(),
            u: spec.frame.u,
            v: spec.frame.v,
            normal: unit3(spec.frame.normal()),
            outline: spec.outline.iter().map(|p| [p.x_m, p.y_m]).collect(),
            openings: spec
                .openings
                .iter()
                .map(|o| {
                    (
                        o.name.clone(),
                        o.outline.iter().map(|p| [p.x_m, p.y_m]).collect(),
                    )
                })
                .collect(),
            shared: Vec::new(),
        });
    }
    let edges: Vec<Vec<[P3; 2]>> = surfaces.iter().map(Surface::edges).collect();
    for (k, s) in surfaces.iter_mut().enumerate() {
        // Lado comum: pelo menos dois dos pontos a 1/4, 1/2 e 3/4 dele sobre
        // arestas de uma mesma outra superfície (um só ponto é um encontro
        // em T ou um canto).
        s.shared = edges[k]
            .iter()
            .map(|[a, b]| {
                edges.iter().enumerate().any(|(o, e)| {
                    o != k
                        && [0.25, 0.5, 0.75]
                            .iter()
                            .filter(|f| {
                                let m: P3 = std::array::from_fn(|i| a[i] + *f * (b[i] - a[i]));
                                e.iter().any(|e| distance3(m, *e) <= SHARED)
                            })
                            .count()
                            >= 2
                })
            })
            .collect();
    }
    // Todas as superfícies vizinhas cuja aresta do contorno passa pelo ponto.
    let neighbours = |own: usize, p: P3| -> Vec<usize> {
        (0..surfaces.len())
            .filter(|&k| k != own && edges[k].iter().any(|e| distance3(p, *e) <= SHARED))
            .collect()
    };
    // Superfície em cujo interior (longe das arestas) o ponto cai.
    let tee = |own: usize, p: P3| -> Option<usize> {
        (0..surfaces.len()).find(|&k| {
            let s = &surfaces[k];
            let (q, gap) = s.local(p);
            k != own
                && gap <= SHARED
                && inside(&s.outline, q)
                && !s.openings.iter().any(|(_, o)| inside(o, q))
                && edges[k].iter().all(|e| distance3(p, *e) > SHARED)
        })
    };
    let mut v = Vec::new();
    // Geração das barras: linhas distribuídas simetricamente na região,
    // com o espaçamento declarado.
    let mut bars: Vec<Generated> = Vec::new();
    // Por conjunto: posições das linhas com barra ou inteiras numa abertura.
    let mut lines: Vec<Vec<f64>> = vec![Vec::new(); c.bar_sets.len()];
    for (k, set) in c.bar_sets.iter().enumerate() {
        let s = &surfaces[set.surface];
        let (t, n) = s.axes(set.direction);
        let (lo, hi) = range(&set.region_m, n);
        let count = ((hi - lo) / set.spacing_m + EPS).floor().max(1.0) as usize;
        let first = lo + (hi - lo - (count - 1) as f64 * set.spacing_m) / 2.0;
        let follow = set
            .continues
            .as_ref()
            .and_then(|name| c.bar_sets.iter().find(|o| o.name == *name))
            .map(|o| o.surface);
        for line in 0..count {
            cx.alive()?;
            let offset = first + line as f64 * set.spacing_m;
            let (pieces, interrupted) = clip(s, &set.region_m, t, n, offset);
            if !pieces.is_empty() || !interrupted.is_empty() {
                lines[k].push(offset);
            }
            for (span, ends, sines) in pieces {
                let point = |x: f64| [n[0] * offset + t[0] * x, n[1] * offset + t[1] * x];
                let mut trimmed = span;
                let mut shared = [None, None];
                let mut tees = [None, None];
                for side in 0..2 {
                    let p = s.at(point(span[side]));
                    if ends[side] == End::Outline {
                        let found = neighbours(set.surface, p);
                        shared[side] = follow
                            .filter(|f| found.contains(f))
                            .or_else(|| found.first().copied());
                        if shared[side].is_none() {
                            tees[side] = tee(set.surface, p);
                        }
                    }
                    // Cobrimento medido perpendicularmente à borda.
                    let trim = match ends[side] {
                        End::Opening => cover / sines[side].max(MIN_SINE),
                        End::Outline if shared[side].is_none() => cover / sines[side].max(MIN_SINE),
                        _ => 0.0,
                    };
                    trimmed[side] += if side == 0 { trim } else { -trim };
                }
                if trimmed[1] - trimmed[0] <= 1.0e-6 {
                    continue;
                }
                bars.push(Generated {
                    set: k,
                    offset,
                    t: trimmed,
                    points: [point(trimmed[0]), point(trimmed[1])],
                    shared,
                    tee: tees,
                    extension: [0.0; 2],
                });
            }
            if bars.len() > MAX_BARS {
                return stop(
                    CheckState::OutOfDomain,
                    format!(
                        "Mais de {MAX_BARS} barras geradas: reduza as regiões ou aumente os espaçamentos."
                    ),
                );
            }
        }
    }
    // Conjuntos sem barras e encontros em T.
    for (k, set) in c.bar_sets.iter().enumerate() {
        if members(&bars, k).next().is_none() {
            v.push(Verification::blocked(
                "barras",
                &set.name,
                "",
                CheckState::IncompleteData,
                "O conjunto não gerou nenhuma barra: a região não cruza a superfície fora das aberturas.",
            ));
        }
        if let Some(other) = members(&bars, k).flat_map(|b| b.tee).flatten().next() {
            v.push(Verification::blocked(
                "encontro em T",
                &set.name,
                "",
                CheckState::IncompleteData,
                format!(
                    "Pontas de barra caem no interior de '{}', longe das arestas dela: encontro em T não suportado; a ancoragem nessa superfície não é verificada.",
                    surfaces[other].name
                ),
            ));
        }
    }
    // Continuidade nas arestas comuns entre superfícies.
    let mut links: Vec<(usize, usize)> = Vec::new();
    let mut extensions: Vec<(usize, usize, f64)> = Vec::new();
    for (a, set) in c.bar_sets.iter().enumerate() {
        let mut by_neighbour: Vec<(usize, Vec<(usize, usize)>)> = Vec::new();
        for (i, b) in bars.iter().enumerate().filter(|(_, b)| b.set == a) {
            for side in 0..2 {
                if let Some(other) = b.shared[side] {
                    match by_neighbour.iter_mut().find(|x| x.0 == other) {
                        Some(x) => x.1.push((i, side)),
                        None => by_neighbour.push((other, vec![(i, side)])),
                    }
                }
            }
        }
        for (other, ends) in by_neighbour {
            let element = format!("{} → {}", set.name, surfaces[other].name);
            let next = set
                .continues
                .as_ref()
                .and_then(|name| c.bar_sets.iter().position(|o| o.name == *name))
                .filter(|&k| c.bar_sets[k].surface == other);
            let Some(nc) = next else {
                // Dispensada só quando o conjunto vizinho declara continuar
                // neste e tem barras chegando à mesma aresta: o par é
                // conferido do lado dele.
                let checked = c.bar_sets.iter().enumerate().any(|(k, o)| {
                    o.surface == other
                        && o.continues.as_deref() == Some(set.name.as_str())
                        && members(&bars, k).any(|b| b.shared.contains(&Some(set.surface)))
                });
                if !checked {
                    v.push(Verification::blocked(
                        "continuidade",
                        &element,
                        "",
                        CheckState::DoesNotSatisfy,
                        format!(
                            "{} barras terminam na aresta comum com '{}' sem um conjunto dessa superfície que as continue.",
                            ends.len(),
                            surfaces[other].name
                        ),
                    ));
                }
                continue;
            };
            let follow = &c.bar_sets[nc];
            let starts: Vec<(usize, usize)> = bars
                .iter()
                .enumerate()
                .filter(|(_, b)| b.set == nc)
                .flat_map(|(j, b)| {
                    (0..2)
                        .filter(move |&js| b.shared[js] == Some(set.surface))
                        .map(move |js| (j, js))
                })
                .collect();
            if starts.is_empty() {
                v.push(Verification::blocked(
                    "continuidade",
                    &element,
                    "",
                    CheckState::DoesNotSatisfy,
                    format!(
                        "O conjunto '{}' não tem barras que comecem na aresta comum.",
                        follow.name
                    ),
                ));
                continue;
            }
            let s = &surfaces[set.surface];
            let f = &surfaces[other];
            let nearest = |i: usize, side: usize| {
                let p = s.at(bars[i].points[side]);
                starts
                    .iter()
                    .map(|&(j, js)| {
                        let q = f.at(bars[j].points[js]);
                        (dot3(sub3(p, q), sub3(p, q)).sqrt(), j, js)
                    })
                    .fold((f64::INFINITY, 0, 0), |x, y| if y.0 < x.0 { y } else { x })
            };
            // Correspondência de faces pela orientação das normais em
            // relação à aresta comum: a normal de uma superfície, girada em
            // torno da aresta até a outra, dá a face que continua a mesma.
            let (i0, side0) = ends[0];
            let (_, j0, js0) = nearest(i0, side0);
            let p0 = s.at(bars[i0].points[side0]);
            let edge = edges[other]
                .iter()
                .find(|e| distance3(p0, **e) <= SHARED)
                .map_or([0.0; 3], |[a, b]| unit3(sub3(*b, *a)));
            let inward = |x: &Surface<'_>, g: &Generated, side: usize| {
                let d = [
                    g.points[1][0] - g.points[0][0],
                    g.points[1][1] - g.points[0][1],
                ];
                let t3: P3 = std::array::from_fn(|k| x.u[k] * d[0] + x.v[k] * d[1]);
                let t3 = if side == 0 { t3 } else { t3.map(|y| -y) };
                let across = cross3(x.normal, edge);
                if dot3(across, t3) < 0.0 {
                    across.map(|y| -y)
                } else {
                    across
                }
            };
            let da = inward(s, &bars[i0], side0);
            let db = inward(f, &bars[j0], js0);
            let (sa, sb) = (face_sign(set.face), face_sign(follow.face));
            let turned = cross3(cross3(da.map(|y| -y), s.normal), db);
            let matched = sa * sb * dot3(turned, f.normal) > 0.0;
            let inner = sa * dot3(s.normal, db) > 1.0e-6;
            if inner && matched {
                v.push(Verification::blocked(
                    "continuidade: canto reentrante",
                    &element,
                    "",
                    CheckState::DoesNotSatisfy,
                    format!(
                        "A face {} de '{}' é a interna do canto e o conjunto '{}' a continua dobrada na mesma face: tracionada, a barra dobrada no canto reentrante tende a se retificar e arrancar o cobrimento. Cruze as barras, ancorando cada uma na face oposta da outra superfície.",
                        face_text(set.face),
                        s.name,
                        follow.name
                    ),
                ));
                continue;
            }
            if !inner && !matched {
                v.push(Verification::blocked(
                    "continuidade: face",
                    &element,
                    "",
                    CheckState::DoesNotSatisfy,
                    format!(
                        "A face {} de '{}' continua na face {} de '{}', não na face {}: as normais em relação à aresta comum não correspondem.",
                        face_text(set.face),
                        s.name,
                        face_text(if sb > 0.0 {
                            SurfaceFace::Negative
                        } else {
                            SurfaceFace::Positive
                        }),
                        f.name,
                        face_text(follow.face)
                    ),
                ));
                continue;
            }
            // Barra dobrada: mesma face, canto externo (ou plano) e mesma
            // bitola; na face interna as barras se cruzam e são peças
            // separadas.
            let bent = matched && (follow.diameter_m - set.diameter_m).abs() < 1.0e-9;
            v.push(Verification::at_least(
                "continuidade: área",
                &element,
                "",
                area(follow.diameter_m) / follow.spacing_m,
                area(set.diameter_m) / set.spacing_m,
                "m²/m",
                "área por metro do conjunto que continua contra a das barras que chegam",
            ));
            let mut worst: f64 = 0.0;
            let mut entry = f64::INFINITY;
            for (i, side) in ends {
                let (best, j, js) = nearest(i, side);
                worst = worst.max(best);
                if best <= follow.spacing_m {
                    entry = entry.min(bars[j].length());
                    extensions.push((i, side, bars[j].length()));
                    extensions.push((j, js, bars[i].length()));
                    if bent && best <= SHARED {
                        links.push((i, j));
                    }
                }
            }
            v.push(Verification::at_most(
                "continuidade: posição",
                &element,
                "",
                worst,
                follow.spacing_m,
                "m",
                "maior distância entre a ponta de uma barra que chega e o início da barra mais próxima do conjunto que continua, contra o espaçamento deste",
            ));
            if entry.is_finite() {
                v.push(
                    Verification::at_least(
                        "continuidade: entrada",
                        &element,
                        "",
                        entry,
                        lb(follow.diameter_m),
                        "m",
                        "menor comprimento das barras que continuam, dentro da superfície vizinha, contra φ/4·fyd/fbd",
                    )
                    .by(&c.bond_strength_pa),
                );
            }
        }
    }
    for (i, side, l) in extensions {
        bars[i].extension[side] = bars[i].extension[side].max(l);
    }
    // Espaçamento, taxa mínima e cobrimento pelas barras geradas.
    for (k, set) in c.bar_sets.iter().enumerate() {
        cx.alive()?;
        let s = &surfaces[set.surface];
        if members(&bars, k).next().is_none() {
            continue;
        }
        let free = s.free_edges();
        // A ponta que chega a uma aresta comum não conta contra o lado em
        // que está.
        let nearest = members(&bars, k)
            .flat_map(|g| {
                free.iter()
                    .filter(move |e| {
                        (0..2).all(|side| {
                            g.shared[side].is_none() || point_segment(g.points[side], **e) > SHARED
                        })
                    })
                    .map(move |e| segment_segment(g.points, *e))
            })
            .fold(f64::INFINITY, f64::min);
        if nearest.is_finite() {
            v.push(
                Verification::at_least(
                    "cobrimento",
                    &set.name,
                    "",
                    (nearest * 1.0e9).round() / 1.0e9,
                    cover,
                    "m",
                    "menor distância das barras geradas ao contorno livre e às aberturas (arredondada ao nanômetro), contra o cobrimento nominal",
                )
                .by(&input.durability.nominal_cover_m),
            );
        }
        if set.role != (BarSetRole::Main {}) {
            continue;
        }
        let gap = lines[k].windows(2).map(|w| w[1] - w[0]).fold(0.0, f64::max);
        let spacing = if lines[k].len() > 1 {
            gap
        } else {
            set.spacing_m
        };
        v.push(
            Verification::at_most(
                "espaçamento",
                &set.name,
                "",
                spacing,
                c.maximum_spacing_m.value,
                "m",
                "maior distância entre linhas vizinhas geradas do conjunto",
            )
            .by(&c.maximum_spacing_m),
        );
        let (_, n) = s.axes(set.direction);
        let (rlo, rhi) = range(&set.region_m, n);
        let (slo, shi) = range(&s.outline, n);
        let width = rhi.min(shi) - rlo.max(slo);
        let ratio = if width > 0.0 {
            lines[k].len() as f64 * area(set.diameter_m) / (width * s.thickness)
        } else {
            0.0
        };
        v.push(
            Verification::at_least(
                "taxa mínima",
                &set.name,
                "",
                ratio,
                c.minimum_steel_ratio.value,
                "1",
                "linhas geradas vezes a área da bitola sobre a largura da região dentro da superfície e a espessura bruta",
            )
            .by(&c.minimum_steel_ratio),
        );
    }
    // Lajes: conjunto principal com barras nas duas direções e nas duas
    // faces.
    for (si, s) in surfaces.iter().enumerate() {
        if s.panel {
            continue;
        }
        for face in [SurfaceFace::Positive, SurfaceFace::Negative] {
            for direction in [BarDirection::X, BarDirection::Y] {
                let present = c.bar_sets.iter().enumerate().any(|(k, x)| {
                    x.surface == si
                        && x.face == face
                        && x.direction == direction
                        && x.role == BarSetRole::Main {}
                        && members(&bars, k).next().is_some()
                });
                if !present {
                    v.push(Verification::blocked(
                        "armadura principal",
                        &format!(
                            "{} face {} {}",
                            s.name,
                            face_text(face),
                            direction_text(direction)
                        ),
                        "",
                        CheckState::IncompleteData,
                        format!(
                            "Nenhum conjunto principal com barras na camada face {} direção {}: a laje pede armadura nas duas direções e nas duas faces, com a taxa mínima.",
                            face_text(face),
                            direction_text(direction)
                        ),
                    ));
                }
            }
        }
    }
    // Flexão nas faixas com as barras que atravessam o corte.
    let flexure = surfaces
        .iter()
        .any(|s| !s.panel && !s.input.strips.is_empty());
    let combined = if flexure {
        if cx.second_order.is_some() {
            return stop(
                CheckState::OutOfDomain,
                "Segunda ordem não se aplica às cascas; use a análise linear para as lajes.",
            );
        }
        Some(cx.responses(c.rule_id, false)?)
    } else {
        None
    };
    let mut flexure_reports: Vec<FlexureReport> = Vec::new();
    for (si, s) in surfaces.iter().enumerate() {
        if s.panel {
            v.push(Verification::blocked(
                "flexão",
                &s.name,
                "",
                CheckState::OutOfDomain,
                "Parede: a força normal muda a resistência; a flexão das barras detalhadas fica com a verificação de parede (wall). Aqui só detalhamento, aberturas e continuidade.",
            ));
            continue;
        }
        if s.input.strips.is_empty() {
            v.push(Verification::blocked(
                "flexão",
                &s.name,
                "",
                CheckState::IncompleteData,
                "Nenhuma faixa declarada: a resistência das barras não foi comparada aos momentos.",
            ));
            continue;
        }
        let Some(combined) = &combined else {
            continue;
        };
        for strip in &s.input.strips {
            cx.alive()?;
            let m = strip_means(
                cx,
                s.input.surface_id,
                s.input.reinforcement_angle_deg,
                strip,
                &combined.responses,
            )?;
            let direction = if m.x_bars {
                BarDirection::X
            } else {
                BarDirection::Y
            };
            let element = format!("{} / {}", s.name, strip.name);
            let (a, b) = (strip.start_m, strip.end_m);
            let length = (b[0] - a[0]).hypot(b[1] - a[1]);
            let w = [(b[0] - a[0]) / length, (b[1] - a[1]) / length];
            let (t, _) = s.axes(direction);
            let governing = |means: &[f64]| -> Step<(usize, f64)> {
                match means
                    .iter()
                    .copied()
                    .enumerate()
                    .reduce(|x, y| if y.1 > x.1 { y } else { x })
                {
                    Some(x) => Ok(x),
                    None => stop(CheckState::IncompleteData, "Regra sem combinações."),
                }
            };
            for (index, face) in [(0, SurfaceFace::Positive), (1, SurfaceFace::Negative)] {
                // Barras da camada que atravessam o corte: posição ao longo
                // do corte, área desenvolvida e bitola.
                let mut crossing: Vec<(f64, f64, f64)> = Vec::new();
                for g in &bars {
                    let set = &c.bar_sets[g.set];
                    if set.surface != si || set.face != face || set.direction != direction {
                        continue;
                    }
                    let p = g.points[0];
                    let ap = [a[0] - p[0], a[1] - p[1]];
                    let det = cross(t, w);
                    let along = cross(ap, w) / det;
                    let across = cross(ap, t) / det;
                    let tol = 1.0e-9 * length.max(1.0);
                    if along < -tol
                        || along > g.length() + tol
                        || across < -tol
                        || across > length + tol
                    {
                        continue;
                    }
                    let l = lb(set.diameter_m);
                    let developed = ((along + g.extension[0]) / l)
                        .min((g.length() - along + g.extension[1]) / l)
                        .clamp(0.0, 1.0);
                    crossing.push((across, area(set.diameter_m) * developed, set.diameter_m));
                }
                let outer = c
                    .bar_sets
                    .iter()
                    .filter(|x| {
                        x.surface == si && x.face == face && x.direction == s.input.outer_direction
                    })
                    .map(|x| x.diameter_m)
                    .fold(0.0, f64::max);
                let resist = |v: &mut Vec<Verification>,
                              flexure_reports: &mut Vec<FlexureReport>,
                              part: &str,
                              element: &str,
                              span: [f64; 2],
                              width: f64,
                              i: usize,
                              mean: f64|
                 -> Step<()> {
                    let combination = combined.usage.combinations[i].id.clone();
                    let name = resist_name("flexão", direction, face);
                    let tol = 1.0e-9 * length.max(1.0);
                    let within: Vec<&(f64, f64, f64)> = crossing
                        .iter()
                        .filter(|x| x.0 >= span[0] - tol && x.0 <= span[1] + tol)
                        .collect();
                    let steel: f64 = within.iter().map(|x| x.1).sum();
                    let largest = within.iter().map(|x| x.2).fold(0.0, f64::max);
                    let provided = steel / width;
                    if provided <= 0.0 {
                        v.push(Verification::blocked(
                            &name,
                            element,
                            &combination,
                            CheckState::DoesNotSatisfy,
                            format!(
                                "Momento médio de {:.3} kN·m/m e nenhuma barra ancorada atravessa o corte.",
                                mean / 1e3
                            ),
                        ));
                        return Ok(());
                    }
                    let offset = if direction == s.input.outer_direction {
                        largest / 2.0
                    } else {
                        outer + largest / 2.0
                    };
                    let depth = s.thickness - cover - offset;
                    let (u, ratio) = utilisation(
                        Strip::Solid {
                            thickness_m: s.thickness,
                        },
                        mean,
                        depth,
                        provided,
                        &input.concrete,
                        &input.steel,
                    )
                    .map_err(|e| refused(&e))?;
                    let mut check = Verification::at_most(
                        &name,
                        element,
                        &combination,
                        mean,
                        mean / u,
                        "N·m/m",
                        &format!(
                            "média do momento de Wood–Armer ({part}) contra a seção de 1 m com {:.3} cm²/m das barras que atravessam o corte (cada uma pela fração desenvolvida) e altura útil {depth:.4} m",
                            provided * 1e4
                        ),
                    )
                    .by(&input.durability.nominal_cover_m);
                    check.utilisation = Some(u);
                    v.push(check);
                    if let Some(ratio) = ratio {
                        v.push(
                            Verification::at_most(
                                &resist_name("x/d", direction, face),
                                element,
                                &combination,
                                ratio,
                                c.maximum_neutral_axis.value,
                                "",
                                "linha neutra no estado limite último com as barras que atravessam o corte",
                            )
                            .by(&c.maximum_neutral_axis),
                        );
                    }
                    flexure_reports.push(FlexureReport {
                        surface: s.name.clone(),
                        strip: strip.name.clone(),
                        part: part.into(),
                        face,
                        direction,
                        combination,
                        mean_nm_per_m: mean,
                        width_m: width,
                        provided_m2_per_m: provided,
                        effective_depth_m: depth,
                    });
                    Ok(())
                };
                let (i, mean) = governing(&m.means[index])?;
                if mean > 0.0 {
                    resist(
                        &mut v,
                        &mut flexure_reports,
                        "corte",
                        &element,
                        [0.0, m.length_m],
                        m.width_m,
                        i,
                        mean,
                    )?;
                }
                // Borda livre: a torção se concentra junto à borda; a faixa
                // de borda declarada é comparada às barras que a
                // atravessam, como na verificação de laje.
                for (end, label) in ["inicio", "fim"].iter().enumerate() {
                    if !m.free[end] {
                        continue;
                    }
                    let Some(band) = &m.bands[end] else {
                        v.push(Verification::blocked(
                            &resist_name("faixa de borda", direction, face),
                            &element,
                            "",
                            CheckState::IncompleteData,
                            format!(
                                "O {label} do corte está numa borda livre: declare a largura da faixa de borda (menor que a do corte e fora das aberturas) para compará-la às barras que a atravessam."
                            ),
                        ));
                        continue;
                    };
                    let (i, mean) = governing(&band.means[index])?;
                    if mean > 0.0 {
                        resist(
                            &mut v,
                            &mut flexure_reports,
                            &format!("faixa de borda ({label})"),
                            &format!("{element} (faixa de borda, {label})"),
                            [band.from_m, band.to_m],
                            band.width_m,
                            i,
                            mean,
                        )?;
                    }
                }
            }
        }
    }
    // Aberturas: reposição das barras interrompidas. Em cada camada, toda
    // linha de barras principais que atravessa a abertura e tem barra dos
    // dois lados terminando a até φ/4·fyd/fbd da borda dela conta como
    // interrompida, qualquer que seja o recorte das regiões.
    let reach = c.opening_reach_m.value;
    let mut impacts: Vec<OpeningImpact> = Vec::new();
    for set in &c.bar_sets {
        if let BarSetRole::Opening { opening } = set.role
            && opening >= surfaces[set.surface].openings.len()
        {
            v.push(Verification::blocked(
                "reforço",
                &set.name,
                "",
                CheckState::DoesNotSatisfy,
                format!(
                    "A superfície '{}' não tem a abertura {opening}: o reforço não está vinculado a nenhuma abertura.",
                    surfaces[set.surface].name
                ),
            ));
        }
    }
    for (si, s) in surfaces.iter().enumerate() {
        for (j, (opening, ring)) in s.openings.iter().enumerate() {
            for face in [SurfaceFace::Positive, SurfaceFace::Negative] {
                for direction in [BarDirection::X, BarDirection::Y] {
                    cx.alive()?;
                    let layer = |k: usize| {
                        let x = &c.bar_sets[k];
                        x.surface == si && x.face == face && x.direction == direction
                    };
                    let (t, n) = s.axes(direction);
                    let (nlo, nhi) = range(ring, n);
                    let main: Vec<usize> = (0..bars.len())
                        .filter(|&i| {
                            let k = bars[i].set;
                            layer(k) && c.bar_sets[k].role == BarSetRole::Main {}
                        })
                        .collect();
                    let mut offsets: Vec<f64> = main
                        .iter()
                        .map(|&i| bars[i].offset)
                        .filter(|o| *o > nlo + EPS && *o < nhi - EPS)
                        .collect();
                    offsets.sort_by(f64::total_cmp);
                    offsets.dedup_by(|x, y| (*x - *y).abs() <= EPS);
                    let mut interrupted: Vec<InterruptedBar> = Vec::new();
                    for o in offsets {
                        let mut chord: Vec<f64> = Vec::new();
                        for i in 0..ring.len() {
                            let (p, q) = (ring[i], ring[(i + 1) % ring.len()]);
                            let (pn, qn) = (dot(p, n) - o, dot(q, n) - o);
                            if (pn > 0.0) != (qn > 0.0) {
                                let r = pn / (pn - qn);
                                let x = [p[0] + r * (q[0] - p[0]), p[1] + r * (q[1] - p[1])];
                                chord.push(dot(x, t));
                            }
                        }
                        let (Some(ca), Some(cb)) = (
                            chord.iter().copied().reduce(f64::min),
                            chord.iter().copied().reduce(f64::max),
                        ) else {
                            continue;
                        };
                        let diameter = |i: usize| c.bar_sets[bars[i].set].diameter_m;
                        let left = main
                            .iter()
                            .copied()
                            .filter(|&i| {
                                let g = &bars[i];
                                (g.offset - o).abs() <= EPS
                                    && g.t[1] <= ca + EPS
                                    && ca - g.t[1] <= lb(diameter(i))
                            })
                            .reduce(|x, y| if bars[y].t[1] > bars[x].t[1] { y } else { x });
                        let Some(l) = left else {
                            continue;
                        };
                        let half = c.bar_sets[bars[l].set].spacing_m / 2.0;
                        let right = main
                            .iter()
                            .copied()
                            .filter(|&i| {
                                let g = &bars[i];
                                (g.offset - o).abs() <= half + EPS
                                    && g.t[0] >= cb - EPS
                                    && g.t[0] - cb <= lb(diameter(i))
                            })
                            .reduce(|x, y| if bars[y].t[0] < bars[x].t[0] { y } else { x });
                        let Some(r) = right else {
                            continue;
                        };
                        interrupted.push(InterruptedBar {
                            set: c.bar_sets[bars[l].set].name.clone(),
                            offset_m: o,
                            diameter_m: diameter(l).max(diameter(r)),
                            pieces: vec![l, r],
                        });
                    }
                    let trimmers: Vec<usize> = (0..c.bar_sets.len())
                        .filter(|&k| {
                            layer(k) && c.bar_sets[k].role == BarSetRole::Opening { opening: j }
                        })
                        .collect();
                    if interrupted.is_empty() && trimmers.is_empty() {
                        continue;
                    }
                    let (tlo, thi) = range(ring, t);
                    let mut replaced = 0.0;
                    for k in trimmers {
                        let set = &c.bar_sets[k];
                        let l = lb(set.diameter_m);
                        let beside: Vec<&Generated> = members(&bars, k)
                            .filter(|g| {
                                let d = (nlo - g.offset).max(g.offset - nhi);
                                d > EPS && d <= reach + EPS
                            })
                            .collect();
                        if beside.is_empty() {
                            v.push(
                                Verification::blocked(
                                    "reforço",
                                    &set.name,
                                    "",
                                    CheckState::DoesNotSatisfy,
                                    format!(
                                        "Nenhuma barra do conjunto fica ao lado da abertura '{opening}' a até {reach:.3} m dela."
                                    ),
                                )
                                .by(&c.opening_reach_m),
                            );
                            continue;
                        }
                        let mut shortest = f64::INFINITY;
                        for g in beside {
                            let past = (tlo - g.t[0]).min(g.t[1] - thi);
                            shortest = shortest.min(past);
                            if past >= l * (1.0 - EPS) {
                                replaced += area(set.diameter_m);
                            }
                        }
                        v.push(
                            Verification::at_least(
                                "ancoragem do reforço",
                                &set.name,
                                "",
                                shortest,
                                l,
                                "m",
                                "menor prolongamento das barras ao lado da abertura além de cada lado dela, contra φ/4·fyd/fbd",
                            )
                            .by(&c.bond_strength_pa),
                        );
                    }
                    let lost: f64 = interrupted.iter().map(|b| area(b.diameter_m)).sum();
                    let element = format!(
                        "{} / {opening} face {} {}",
                        s.name,
                        face_text(face),
                        direction_text(direction)
                    );
                    if !interrupted.is_empty() {
                        v.push(
                            Verification::at_least(
                                "reposição na abertura",
                                &element,
                                "",
                                replaced,
                                lost,
                                "m²",
                                "área das barras de reforço desta abertura, paralelas, ao lado dela dentro do alcance e prolongadas φ/4·fyd/fbd além de cada lado, contra a área das barras interrompidas",
                            )
                            .by(&c.opening_reach_m),
                        );
                    }
                    impacts.push(OpeningImpact {
                        surface: s.name.clone(),
                        opening: opening.clone(),
                        face,
                        direction,
                        interrupted,
                        interrupted_area_m2: lost,
                        replaced_area_m2: replaced,
                    });
                }
            }
        }
    }
    // Punção: armadura vinculada à verificação que a exige, posicionada em
    // volta do pilar.
    let mut stud_positions: Vec<(P2, Vec<P2>)> = Vec::new();
    for p in &c.punching_sets {
        let s = &surfaces[p.surface];
        let found = cx.state.checks.iter().find(|x| x.id == p.check_id);
        let problem = match found.map(|x| &x.spec.kind) {
            None => Some("a verificação de punção indicada não existe".to_string()),
            Some(CheckKind::Punching(q)) if q.surface_id != s.input.surface_id => Some(format!(
                "a verificação de punção é de outra superfície, não de '{}'",
                s.name
            )),
            Some(CheckKind::Punching(q)) if q.reinforcement.is_none() => {
                Some("a verificação de punção não declara armadura".into())
            }
            Some(CheckKind::Punching(_)) => None,
            Some(_) => Some("a verificação indicada não é de punção".into()),
        };
        let blocked = |problem: String| {
            Verification::blocked(
                "punção",
                &p.name,
                "",
                CheckState::IncompleteData,
                format!("Conjunto de punção sem vínculo válido: {problem}."),
            )
        };
        if let Some(problem) = problem {
            v.push(blocked(problem));
            stud_positions.push(([0.0; 2], Vec::new()));
            continue;
        }
        let Some(CheckKind::Punching(q)) = found.map(|x| &x.spec.kind) else {
            stud_positions.push(([0.0; 2], Vec::new()));
            continue;
        };
        let Some(r) = &q.reinforcement else {
            stud_positions.push(([0.0; 2], Vec::new()));
            continue;
        };
        let column = cx.bar(q.member_id).ok().map(|b| match q.member_end {
            MemberEnd::Start => b.start,
            MemberEnd::End => b.end,
        });
        let Some((centre, gap)) = column.map(|x| s.local(x)) else {
            v.push(blocked(
                "o pilar da verificação de punção não está no modelo".into(),
            ));
            stud_positions.push(([0.0; 2], Vec::new()));
            continue;
        };
        if gap > SHARED {
            v.push(blocked(format!(
                "o pilar da verificação de punção está a {gap:.4} m do plano de '{}'",
                s.name
            )));
            stud_positions.push(([0.0; 2], Vec::new()));
            continue;
        }
        v.push(Verification::at_least(
            "punção: área por linha",
            &p.name,
            "",
            p.per_row as f64 * area(p.diameter_m),
            r.area_per_row_m2,
            "m²",
            "barras por linha vezes a área da bitola, contra a área por linha da verificação de punção",
        ));
        v.push(Verification::at_most(
            "punção: espaçamento radial",
            &p.name,
            "",
            p.radial_spacing_m,
            r.radial_spacing_m,
            "m",
            "espaçamento radial detalhado contra o da verificação de punção",
        ));
        v.push(
            Verification::at_most(
                "punção: primeira linha",
                &p.name,
                "",
                p.first_row_m,
                c.punching_first_row_m.value,
                "m",
                "distância da face do pilar à primeira linha contra o máximo declarado",
            )
            .by(&c.punching_first_row_m),
        );
        v.push(
            Verification::at_most(
                "punção: altura",
                &p.name,
                "",
                p.height_m,
                s.thickness - 2.0 * cover,
                "m",
                "altura do conector contra a espessura menos os dois cobrimentos",
            )
            .by(&input.durability.nominal_cover_m),
        );
        let turn = (p.angle_deg - r.angle_deg).abs();
        v.push(Verification::at_most(
            "punção: ângulo",
            &p.name,
            "",
            if turn <= 1.0e-9 { 0.0 } else { turn },
            0.0,
            "°",
            "diferença entre o ângulo dos conectores detalhados e o da verificação de punção",
        ));
        if let Some(reach) = q
            .perimeters
            .iter()
            .filter(|x| x.reinforced)
            .map(|x| x.distance_m)
            .reduce(f64::max)
        {
            v.push(Verification::at_least(
                "punção: alcance",
                &p.name,
                "",
                p.first_row_m + (p.rows - 1) as f64 * p.radial_spacing_m,
                reach,
                "m",
                "distância da face do pilar à última linha (primeira linha mais os espaçamentos) contra o perímetro armado mais afastado da verificação de punção",
            ));
        }
        // Cada linha: conectores igualmente espaçados no trecho do
        // perímetro (a uma distância fixa da face do pilar) que fica dentro
        // da laje, fora das aberturas e a pelo menos um cobrimento das
        // bordas.
        let boundary = s.boundary();
        let valid = |x: P2| {
            inside(&s.outline, x)
                && !s.openings.iter().any(|(_, o)| inside(o, x))
                && boundary.iter().all(|e| point_segment(x, *e) >= cover)
        };
        let mut studs = Vec::new();
        let mut empty = false;
        for row in 0..p.rows {
            let d = p.first_row_m + row as f64 * p.radial_spacing_m;
            let total = 2.0 * (q.column_size_m[0] + q.column_size_m[1]) + 2.0 * PI * d;
            let ds = total / SAMPLES as f64;
            let ok: Vec<bool> = (0..SAMPLES)
                .map(|i| valid(around(centre, q.column_size_m, d, (i as f64 + 0.5) * ds)))
                .collect();
            let length = ok.iter().filter(|x| **x).count() as f64 * ds;
            if length <= 0.0 {
                empty = true;
                continue;
            }
            for k in 0..p.per_row {
                let target = (k as f64 + 0.5) * length / p.per_row as f64;
                let mut walked = 0.0;
                for (i, _) in ok.iter().enumerate().filter(|(_, x)| **x) {
                    if walked + ds >= target {
                        let at = i as f64 * ds + (target - walked);
                        studs.push(around(centre, q.column_size_m, d, at));
                        break;
                    }
                    walked += ds;
                }
            }
        }
        if empty {
            v.push(Verification::blocked(
                "punção: posição",
                &p.name,
                "",
                CheckState::DoesNotSatisfy,
                "Uma linha de conectores cai inteira fora da laje, numa abertura ou a menos de um cobrimento das bordas.",
            ));
        }
        stud_positions.push((centre, studs));
    }
    for x in &cx.state.checks {
        if let CheckKind::Punching(q) = &x.spec.kind
            && q.reinforcement.is_some()
            && c.surfaces.iter().any(|s| s.surface_id == q.surface_id)
            && !c.punching_sets.iter().any(|p| p.check_id == x.id)
        {
            v.push(Verification::blocked(
                "punção",
                &x.spec.name,
                "",
                CheckState::IncompleteData,
                "A verificação de punção declara armadura e nenhum conjunto de punção a detalha.",
            ));
        }
    }
    // Quantitativos: barras dobradas nas arestas viram uma peça só.
    let mut parent: Vec<usize> = (0..bars.len()).collect();
    for &(i, j) in &links {
        let (a, b) = (root(&mut parent, i), root(&mut parent, j));
        if a != b {
            parent[a.max(b)] = a.min(b);
        }
    }
    let roots: Vec<usize> = (0..bars.len()).map(|i| root(&mut parent, i)).collect();
    let mut chain_length = vec![0.0; bars.len()];
    let mut chain_bends = vec![0usize; bars.len()];
    for (i, g) in bars.iter().enumerate() {
        chain_length[roots[i]] += g.length();
    }
    for &(i, _) in &links {
        chain_bends[roots[i]] += 1;
    }
    let density = c.steel_density_kg_m3.value;
    let mut marks: Vec<SurfaceMark> = Vec::new();
    let mut chain_mark: Vec<Option<usize>> = vec![None; bars.len()];
    let add = |marks: &mut Vec<SurfaceMark>, diameter: f64, cut: f64, bends: usize, from: usize| {
        let mass = cut * area(diameter) * density;
        if let Some(k) = marks.iter().skip(from).position(|m| {
            (m.diameter_m - diameter).abs() < 1.0e-6
                && (m.cut_length_m - cut).abs() < 1.0e-6
                && m.bends == bends
        }) {
            let m = &mut marks[from + k];
            m.quantity += 1;
            m.mass_kg += mass;
            return from + k;
        }
        marks.push(SurfaceMark {
            mark: format!("N{}", marks.len() + 1),
            diameter_m: diameter,
            cut_length_m: cut,
            bends,
            quantity: 1,
            mass_kg: mass,
        });
        marks.len() - 1
    };
    for (i, g) in bars.iter().enumerate() {
        if roots[i] == i {
            let d = c.bar_sets[g.set].diameter_m;
            chain_mark[i] = Some(add(&mut marks, d, chain_length[i], chain_bends[i], 0));
        }
    }
    let studs_from = marks.len();
    let mut stud_marks = Vec::new();
    for p in &c.punching_sets {
        let mut mark = None;
        for _ in 0..p.rows * p.per_row {
            mark = Some(add(&mut marks, p.diameter_m, p.height_m, 0, studs_from));
        }
        stud_marks.push(mark);
    }
    let total_mass_kg = marks.iter().map(|m| m.mass_kg).sum();
    let report: Vec<SurfaceBar> = bars
        .iter()
        .enumerate()
        .map(|(i, g)| {
            let set = &c.bar_sets[g.set];
            let k = chain_mark[roots[i]].unwrap_or(0);
            SurfaceBar {
                mark: marks[k].mark.clone(),
                set: set.name.clone(),
                surface: surfaces[set.surface].name.clone(),
                start_m: g.points[0],
                end_m: g.points[1],
                length_m: g.length(),
                cut_length_m: chain_length[roots[i]],
                bends: chain_bends[roots[i]],
                diameter_m: set.diameter_m,
                mass_kg: g.length() * area(set.diameter_m) * density,
            }
        })
        .collect();
    let punching: Vec<PunchingSetReport> = c
        .punching_sets
        .iter()
        .zip(stud_marks)
        .zip(stud_positions)
        .map(|((p, mark), (column, studs))| {
            let quantity = p.rows * p.per_row;
            PunchingSetReport {
                name: p.name.clone(),
                check_id: p.check_id,
                mark: mark.map(|k| marks[k].mark.clone()).unwrap_or_default(),
                quantity,
                cut_length_m: p.height_m,
                diameter_m: p.diameter_m,
                mass_kg: quantity as f64 * p.height_m * area(p.diameter_m) * density,
                column_m: column,
                studs_m: studs,
            }
        })
        .collect();
    // Desenhos por camada, com os rótulos afastados quando se sobrepõem a
    // outro rótulo, saem do contorno ou cobrem uma abertura.
    let h = c.label_height_m.value;
    let mut drawings = Vec::new();
    for (si, s) in surfaces.iter().enumerate() {
        let boundary = s.boundary();
        let fits = |p: P2, size: P2| {
            let (x0, x1) = (p[0] - size[0] / 2.0, p[0] + size[0] / 2.0);
            let (y0, y1) = (p[1] - size[1] / 2.0, p[1] + size[1] / 2.0);
            let sides = [
                [[x0, y0], [x1, y0]],
                [[x1, y0], [x1, y1]],
                [[x1, y1], [x0, y1]],
                [[x0, y1], [x0, y0]],
            ];
            let within = |q: P2| q[0] > x0 && q[0] < x1 && q[1] > y0 && q[1] < y1;
            inside(&s.outline, p)
                && !s.openings.iter().any(|(_, o)| inside(o, p))
                && boundary.iter().all(|e| {
                    !within(e[0]) && !within(e[1]) && sides.iter().all(|k| !crosses(*e, *k))
                })
        };
        let studs: Vec<P2> = c
            .punching_sets
            .iter()
            .zip(&punching)
            .filter(|(p, _)| p.surface == si)
            .flat_map(|(_, r)| r.studs_m.iter().copied())
            .collect();
        for face in [SurfaceFace::Positive, SurfaceFace::Negative] {
            for direction in [BarDirection::X, BarDirection::Y] {
                let sets: Vec<usize> = (0..c.bar_sets.len())
                    .filter(|&k| {
                        let x = &c.bar_sets[k];
                        x.surface == si && x.face == face && x.direction == direction
                    })
                    .collect();
                if sets.is_empty() {
                    continue;
                }
                let element = format!(
                    "{} face {} {}",
                    s.name,
                    face_text(face),
                    direction_text(direction)
                );
                let mut labels: Vec<SurfaceLabel> = Vec::new();
                let mut problems: Vec<String> = Vec::new();
                for &k in &sets {
                    let set = &c.bar_sets[k];
                    let mut names: Vec<&str> = Vec::new();
                    for b in report.iter().filter(|b| b.set == set.name) {
                        if !names.contains(&b.mark.as_str()) {
                            names.push(&b.mark);
                        }
                    }
                    let marks_text = match names.as_slice() {
                        [] => String::new(),
                        [first, .., last] if names.len() > 3 => format!("{first} a {last} "),
                        list => format!("{} ", list.join(",")),
                    };
                    let text = format!(
                        "{marks_text}{} φ{} c/{}",
                        set.name,
                        decimal(set.diameter_m * 1000.0),
                        decimal(set.spacing_m * 100.0)
                    );
                    let size = [text.chars().count() as f64 * 0.6 * h, h];
                    let c0 = centroid(&set.region_m);
                    let overlaps = |p: P2, labels: &[SurfaceLabel]| -> Vec<String> {
                        labels
                            .iter()
                            .filter(|o| {
                                (p[0] - o.position_m[0]).abs() < (size[0] + o.size_m[0]) / 2.0
                                    && (p[1] - o.position_m[1]).abs()
                                        < (size[1] + o.size_m[1]) / 2.0
                            })
                            .map(|o| o.set.clone())
                            .collect()
                    };
                    let mut candidates = vec![c0];
                    for step in 1..=3 {
                        for sign in [1.0, -1.0] {
                            candidates.push([c0[0], c0[1] + sign * step as f64 * 1.2 * h]);
                        }
                    }
                    for step in 1..=3 {
                        for sign in [1.0, -1.0] {
                            candidates.push([c0[0] + sign * step as f64 * 1.1 * size[0], c0[1]]);
                        }
                    }
                    let free = candidates.iter().enumerate().find(|(_, p)| {
                        inside(&set.region_m, **p)
                            && fits(**p, size)
                            && overlaps(**p, &labels).is_empty()
                    });
                    let (position, moved) = match free {
                        Some((i, p)) => (*p, i > 0),
                        None => {
                            let others = overlaps(c0, &labels);
                            for o in &others {
                                problems.push(format!("{o} e {}", set.name));
                            }
                            if others.is_empty() || !fits(c0, size) {
                                problems.push(format!(
                                    "{} sai do contorno ou cobre uma abertura",
                                    set.name
                                ));
                            }
                            (c0, false)
                        }
                    };
                    labels.push(SurfaceLabel {
                        set: set.name.clone(),
                        text,
                        position_m: position,
                        size_m: size,
                        moved,
                    });
                }
                if problems.is_empty() {
                    v.push(Verification::at_most(
                        "legibilidade",
                        &element,
                        "",
                        0.0,
                        0.0,
                        "1",
                        "rótulos dos conjuntos (altura declarada) sobrepostos, fora do contorno ou sobre aberturas depois do afastamento automático",
                    )
                    .by(&c.label_height_m));
                } else {
                    v.push(
                        Verification::blocked(
                            "legibilidade",
                            &element,
                            "",
                            CheckState::DoesNotSatisfy,
                            format!(
                                "Rótulos ilegíveis mesmo depois do afastamento automático: {}.",
                                problems.join("; ")
                            ),
                        )
                        .by(&c.label_height_m),
                    );
                }
                let svg = drawing(s, &sets, &bars, &labels, &studs, c);
                drawings.push(LayerDrawing {
                    surface: s.name.clone(),
                    face,
                    direction,
                    labels,
                    svg,
                });
            }
        }
    }
    let mut hypotheses = strength_hypotheses(&basis);
    hypotheses.extend([
        "Barras de cada conjunto: linhas paralelas à direção declarada (x da armadura no ângulo da superfície, y perpendicular), tantas quantas cabem na largura da região com o espaçamento declarado e centradas nela (sobra igual dos dois lados); cada linha é recortada pela região, pelo contorno e pelas aberturas, e cada trecho contínuo é uma barra reta.".into(),
        "Nas pontas sobre o contorno ou sobre uma abertura a barra perde o cobrimento nominal medido perpendicularmente à borda (c/sen θ ao longo da barra, θ o ângulo entre barra e borda, sen θ de no mínimo 0,05); nas pontas sobre uma aresta comum com outra superfície da lista ela chega à aresta e precisa de continuidade. O cobrimento lateral é conferido pela menor distância das barras ao contorno livre e às aberturas.".into(),
        "Uma linha que só tangencia uma abertura (sobre a borda de cima ou de baixo) não é interrompida; as duas bordas são tratadas do mesmo modo.".into(),
        "Espaçamento: maior distância entre linhas geradas vizinhas do conjunto. Taxa mínima: linhas geradas vezes a área da bitola sobre a largura da região dentro da superfície e a espessura bruta. Conjunto sem barras geradas fica bloqueado; cada laje precisa de conjunto principal com barras nas duas faces e nas duas direções.".into(),
        "Flexão: média na faixa do momento de Wood–Armer (a mesma da verificação de laje) contra a seção de 1 m com a área das barras que atravessam o corte dividida pela largura de concreto; cada barra conta pela fração desenvolvida, linear de zero na ponta até φ/4·fyd/fbd, somando o comprimento da barra que a continua na superfície vizinha. x/d vem da mesma seção e é limitado pelo coeficiente declarado.".into(),
        "Borda livre: extremo do corte sobre o contorno ou uma abertura pede a largura da faixa de borda; a média do momento nela é comparada às barras que atravessam esse trecho do corte, sobre a largura de concreto dele. Sem a largura, dados incompletos.".into(),
        "Altura útil: espessura menos cobrimento, menos meia bitola da maior barra que atravessa o corte e, na camada interna, menos a maior bitola da camada externa da mesma face.".into(),
        "Abertura: em cada camada, toda linha de barras principais que atravessa a abertura e tem barra dos dois lados terminando a até φ/4·fyd/fbd da borda dela (linhas do outro lado a até meio espaçamento) conta como interrompida, qualquer que seja o recorte das regiões; a maior área das duas barras precisa ser reposta por barras dos conjuntos de reforço da abertura, na mesma face e direção, ao lado dela a até o alcance declarado e prolongadas φ/4·fyd/fbd além de cada lado.".into(),
        "Punção: cada verificação de punção com armadura numa superfície da lista precisa de um conjunto que a detalhe com área por linha, espaçamento radial, ângulo e alcance compatíveis com ela, primeira linha até o máximo declarado e altura até a espessura menos dois cobrimentos. Os conectores de cada linha ficam a distância constante da face do pilar (retângulo da verificação, cantos arredondados), igualmente espaçados no trecho dentro da laje, fora das aberturas e a pelo menos um cobrimento das bordas.".into(),
        "Continuidade: barras que terminam numa aresta comum precisam de um conjunto da superfície vizinha que comece na mesma aresta, com área por metro pelo menos igual, início a no máximo um espaçamento de cada ponta e comprimento de pelo menos φ/4·fyd/fbd. A face que continua é dada pela normal girada em torno da aresta: no canto externo (ou superfícies no mesmo plano) a mesma face, e a barra de mesma bitola vira uma peça dobrada só no quantitativo; na face interna de um canto reentrante as barras se cruzam e se ancoram na face oposta, e a barra dobrada nessa face é reprovada. Ponta de barra no interior de outra superfície (encontro em T) não é suportada.".into(),
        "Legibilidade: cada conjunto leva um rótulo com as marcas, a bitola e o espaçamento exatos (altura declarada, largura estimada em 0,6 da altura por caractere) no centro da região; sobreposto a outro rótulo, fora do contorno ou sobre uma abertura, é afastado até três passos para cima, para baixo ou para os lados sem sair da região.".into(),
        "Paredes: a flexão com força normal fica com a verificação de parede. Não verificados aqui: cortante, fissuração, emendas por transpasse dentro de uma superfície, ganchos, raio de dobramento, telas soldadas e juntas de concretagem.".into(),
    ]);
    Ok(Body {
        verifications: v,
        hypotheses,
        rules: combined.map(|x| x.usage.clone()).into_iter().collect(),
        detail: CheckDetail::SurfaceDetailing(Box::new(SurfaceDetailingDetail {
            basis,
            bars: report,
            marks,
            punching,
            total_mass_kg,
            openings: impacts,
            flexure: flexure_reports,
            drawings,
        })),
    })
}

/// Planta da camada: x local para a direita e y local para cima.
fn drawing(
    s: &Surface<'_>,
    sets: &[usize],
    bars: &[Generated],
    labels: &[SurfaceLabel],
    studs: &[P2],
    c: &SurfaceDetailingInput,
) -> String {
    let scale = 100.0;
    let pad = 20.0;
    let (xlo, xhi) = range(&s.outline, [1.0, 0.0]);
    let (ylo, yhi) = range(&s.outline, [0.0, 1.0]);
    let px = |p: P2| (pad + (p[0] - xlo) * scale, pad + (yhi - p[1]) * scale);
    let ring = |points: &[P2]| -> String {
        points
            .iter()
            .map(|p| {
                let (x, y) = px(*p);
                format!("{x:.1},{y:.1}")
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    let mut body = String::new();
    let _ = write!(
        body,
        "<polygon points=\"{}\" fill=\"none\" stroke=\"#555\"/>",
        ring(&s.outline)
    );
    for (_, o) in &s.openings {
        let _ = write!(
            body,
            "<polygon points=\"{}\" fill=\"#eee\" stroke=\"#555\"/>",
            ring(o)
        );
    }
    for g in bars.iter().filter(|g| sets.contains(&g.set)) {
        let (a, b) = (px(g.points[0]), px(g.points[1]));
        let main = c.bar_sets[g.set].role == BarSetRole::Main {};
        let _ = write!(
            body,
            "<line x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"{}\"/>",
            a.0,
            a.1,
            b.0,
            b.1,
            if main { "#c00" } else { "#06c" }
        );
    }
    for p in studs {
        let (x, y) = px(*p);
        let _ = write!(
            body,
            "<circle cx=\"{x:.1}\" cy=\"{y:.1}\" r=\"2\" fill=\"#080\"/>"
        );
    }
    for l in labels {
        let (x, y) = px(l.position_m);
        let (w, hh) = (l.size_m[0] * scale, l.size_m[1] * scale);
        let _ = write!(
            body,
            "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{w:.1}\" height=\"{hh:.1}\" fill=\"#fff\" stroke=\"#999\"/><text x=\"{:.1}\" y=\"{:.1}\" font-size=\"{:.1}\">{}</text>",
            x - w / 2.0,
            y - hh / 2.0,
            x - w / 2.0,
            y + hh * 0.35,
            hh * 0.9,
            escape(&l.text)
        );
    }
    let _ = write!(
        body,
        "<text x=\"{pad:.1}\" y=\"{:.1}\" font-size=\"10\">{}</text>",
        pad + (yhi - ylo) * scale + 14.0,
        escape(&s.name)
    );
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {:.1} {:.1}\">{body}</svg>",
        (xhi - xlo) * scale + 2.0 * pad,
        (yhi - ylo) * scale + 2.0 * pad + 20.0
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(input: &DetailSurface) -> Surface<'_> {
        Surface {
            input,
            name: "L".into(),
            panel: false,
            thickness: 0.2,
            angle: 0.0,
            origin: [0.0; 3],
            u: [1.0, 0.0, 0.0],
            v: [0.0, 1.0, 0.0],
            normal: [0.0, 0.0, 1.0],
            outline: vec![[0.0, 0.0], [4.0, 0.0], [4.0, 4.0], [0.0, 4.0]],
            openings: vec![(
                "A".into(),
                vec![[1.5, 1.0], [2.5, 1.0], [2.5, 2.0], [1.5, 2.0]],
            )],
            shared: vec![false; 4],
        }
    }

    fn input() -> DetailSurface {
        DetailSurface {
            surface_id: Uuid::nil(),
            reinforcement_angle_deg: 0.0,
            outer_direction: BarDirection::X,
            strips: vec![],
        }
    }

    #[test]
    fn a_line_through_an_opening_gives_two_pieces_with_their_boundaries() {
        let input = input();
        let s = square(&input);
        let region = [[0.5, 0.0], [4.0, 0.0], [4.0, 4.0], [0.5, 4.0]];
        let (t, n) = s.axes(BarDirection::X);
        let (pieces, cut) = clip(&s, &region, t, n, 1.5);
        assert_eq!(cut, vec![0]);
        assert_eq!(pieces.len(), 2);
        assert_eq!(pieces[0].0, [0.5, 1.5]);
        assert_eq!(pieces[0].1, [End::Region, End::Opening]);
        assert_eq!(pieces[0].2[1], 1.0);
        assert_eq!(pieces[1].0, [2.5, 4.0]);
        assert_eq!(pieces[1].1, [End::Opening, End::Outline]);
        let (pieces, cut) = clip(&s, &region, t, n, 3.0);
        assert!(cut.is_empty());
        assert_eq!(pieces.len(), 1);
        assert_eq!(pieces[0].0, [0.5, 4.0]);
    }

    /// As linhas sobre a borda de baixo (y = 1) e a de cima (y = 2) da
    /// abertura são tratadas do mesmo modo: nenhuma é interrompida.
    #[test]
    fn lines_on_the_two_opening_edges_are_treated_alike() {
        let input = input();
        let s = square(&input);
        let region = [[0.0, 0.0], [4.0, 0.0], [4.0, 4.0], [0.0, 4.0]];
        let (t, n) = s.axes(BarDirection::X);
        let below = clip(&s, &region, t, n, 1.0);
        let above = clip(&s, &region, t, n, 2.0);
        assert!(below.1.is_empty() && above.1.is_empty());
        assert_eq!(below.0.len(), 1);
        assert_eq!(above.0.len(), 1);
    }

    #[test]
    fn labels_keep_the_decimals_of_diameter_and_spacing() {
        assert_eq!(decimal(12.5), "12,5");
        assert_eq!(decimal(6.3), "6,3");
        assert_eq!(decimal(10.0), "10");
        assert_eq!(decimal(0.0125 * 1000.0), "12,5");
    }

    /// Cada ponto do perímetro fica à mesma distância do retângulo.
    #[test]
    fn studs_lie_at_the_row_distance_from_the_column() {
        let size = [0.3, 0.4];
        let d = 0.1;
        let total = 2.0 * (size[0] + size[1]) + 2.0 * PI * d;
        for i in 0..200 {
            let p = around([1.0, 2.0], size, d, total * f64::from(i) / 200.0);
            let (dx, dy) = ((p[0] - 1.0).abs() - 0.15, (p[1] - 2.0).abs() - 0.2);
            let gap = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0);
            assert!((gap - d).abs() < 1e-12, "{i} {p:?} {gap}");
        }
    }
}
