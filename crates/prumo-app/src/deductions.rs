//! PRU-025: regras de dedução de sobreposição num ponto comum.
//!
//! O peso próprio automático desta issue e as ações persistidas da PRU-031
//! usam estas mesmas regras para que nenhum volume seja contado duas vezes:
//!
//! - barra ligada (vínculo físico-analítico) ao objeto de uma superfície
//!   analítica: o objeto conta pela superfície e a barra não recebe peso;
//! - trecho rígido (offset): só a componente ao longo do eixo da barra é
//!   região de ligação; o peso da barra vai só ao trecho flexível;
//! - pilar ligado à laje pelo nó de apoio: a laje conta o volume comum, o
//!   pilar deduz a fração da seção dentro do material (aberturas
//!   descontadas) vezes meia espessura menos o trecho rígido axial;
//! - viga horizontal dentro da espessura da laje: a laje conta o volume
//!   comum, a viga deduz a área em planta dentro do material vezes a altura
//!   comum.
//!
//! As funções são puras: recebem geometria em metros, eixos de engenharia,
//! e devolvem volumes; quem chama cria as ações e o registro.
use crate::loads::{area_centroid, ccw, clip_convex};
use prumo_domain::catalogue::SectionShape;
use prumo_domain::surfaces::SurfaceFrame;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

type V2 = [f64; 2];
type V3 = [f64; 3];

fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// Tolerância angular (cosseno) para considerar uma barra paralela ou
/// perpendicular à normal da laje.
pub const AXIS_COSINE_TOLERANCE: f64 = 1.0e-6;

/// Geometria de uma barra analítica para as deduções.
pub(crate) struct Bar<'a> {
    /// Extremidades do trecho flexível.
    pub ends: [V3; 2],
    pub axis: V3,
    pub local_y: V3,
    pub local_z: V3,
    pub length: f64,
    pub offsets: [V3; 2],
    pub shape: Option<&'a SectionShape>,
    pub area: f64,
}

/// Laje (casca ou tributária) para as deduções, em coordenadas locais.
pub(crate) struct Slab<'a> {
    pub frame: &'a SurfaceFrame,
    pub thickness_m: f64,
    pub outline: &'a [V2],
    pub openings: &'a [Vec<V2>],
}

/// Resultado de uma regra de dedução.
#[derive(Debug, PartialEq)]
pub(crate) enum Overlap {
    /// Volume comum (m³), fração da seção dentro do material, comprimento
    /// comum ao longo do eixo (m) e posição do centro do trecho comum medida
    /// do início do trecho flexível (m).
    Volume {
        volume_m3: f64,
        fraction: f64,
        length_m: f64,
        distance_m: f64,
    },
    /// Sem volume comum.
    None,
    /// Barra inclinada em relação à laje: a regra não se aplica e a dedução
    /// não é feita (quem chama avisa com código e entidade).
    Inclined,
    /// Seção sem contorno conhecido: a dedução não é feita (aviso).
    UnknownShape,
}

/// Comprimento de região de ligação de um trecho rígido: componente axial.
pub(crate) fn rigid_zone_length(offset: V3, axis: V3) -> f64 {
    dot(offset, axis).abs()
}

/// Barras representadas pela superfície do mesmo objeto físico (vínculo
/// físico-analítico declarado): não recebem peso próprio.
pub(crate) fn surface_represented_members(
    links: impl IntoIterator<Item = (Uuid, Uuid)>,
    surface_objects: &BTreeSet<Uuid>,
    members: &BTreeSet<Uuid>,
) -> BTreeMap<Uuid, Uuid> {
    links
        .into_iter()
        .filter(|(physical, analytical)| {
            surface_objects.contains(physical) && members.contains(analytical)
        })
        .map(|(physical, analytical)| (analytical, physical))
        .collect()
}

fn local(frame: &SurfaceFrame, p: V3) -> (V2, f64) {
    let d = sub(p, frame.origin_m.as_array());
    ([dot(d, frame.u), dot(d, frame.v)], dot(d, frame.normal()))
}

/// Área do polígono convexo `piece` dentro do material da laje.
fn inside_material(slab: &Slab<'_>, piece: &[V2]) -> f64 {
    let piece = ccw(piece);
    let mut inside = area_centroid(&clip_convex(slab.outline, &piece)).0.abs();
    for o in slab.openings {
        inside -= area_centroid(&clip_convex(o, &piece)).0.abs();
    }
    inside.max(0.0)
}

/// Pilar ligado à laje pelo nó da extremidade `end`: volume dentro do
/// material da laje, da face média até meia espessura, menos o trecho rígido
/// axial daquela extremidade.
pub(crate) fn column_in_slab(bar: &Bar<'_>, end: usize, node: V3, slab: &Slab<'_>) -> Overlap {
    let normal = slab.frame.normal();
    if (dot(bar.axis, normal).abs() - 1.0).abs() > AXIS_COSINE_TOLERANCE {
        return Overlap::Inclined;
    }
    let half = slab.thickness_m / 2.0;
    let rigid = rigid_zone_length(bar.offsets[end], bar.axis);
    let length = (half - rigid).max(0.0).min(bar.length);
    if length <= 0.0 {
        return Overlap::None;
    }
    let (centre, _) = local(slab.frame, node);
    let footprint: Vec<V2> = match bar.shape {
        Some(SectionShape::Rectangle { width_m, height_m }) => {
            let y = [
                dot(bar.local_y, slab.frame.u),
                dot(bar.local_y, slab.frame.v),
            ];
            let z = [
                dot(bar.local_z, slab.frame.u),
                dot(bar.local_z, slab.frame.v),
            ];
            [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
                .iter()
                .map(|(a, b)| {
                    [
                        centre[0] + a * width_m / 2.0 * y[0] + b * height_m / 2.0 * z[0],
                        centre[1] + a * width_m / 2.0 * y[1] + b * height_m / 2.0 * z[1],
                    ]
                })
                .collect()
        }
        Some(SectionShape::Circle { diameter_m }) => (0..64)
            .map(|k| {
                let t = std::f64::consts::TAU * f64::from(k) / 64.0;
                [
                    centre[0] + diameter_m / 2.0 * t.cos(),
                    centre[1] + diameter_m / 2.0 * t.sin(),
                ]
            })
            .collect(),
        _ => return Overlap::UnknownShape,
    };
    let footprint_area = area_centroid(&footprint).0.abs();
    if footprint_area <= 0.0 {
        return Overlap::UnknownShape;
    }
    let fraction = (inside_material(slab, &footprint) / footprint_area).clamp(0.0, 1.0);
    let volume_m3 = bar.area * fraction * length;
    if volume_m3 <= 0.0 {
        return Overlap::None;
    }
    Overlap::Volume {
        volume_m3,
        fraction,
        length_m: length,
        distance_m: if end == 0 {
            length / 2.0
        } else {
            bar.length - length / 2.0
        },
    }
}

/// Meias dimensões da seção: horizontal perpendicular ao eixo e ao longo da
/// gravidade (caixa envolvente da seção retangular, I, caixão ou circular).
pub(crate) fn section_half_extents(bar: &Bar<'_>, gravity: V3) -> (f64, f64) {
    let (w, h) = match bar.shape {
        Some(
            SectionShape::Rectangle { width_m, height_m }
            | SectionShape::ISection {
                width_m, height_m, ..
            }
            | SectionShape::Box {
                width_m, height_m, ..
            },
        ) => (*width_m, *height_m),
        Some(SectionShape::Circle { diameter_m }) => (*diameter_m, *diameter_m),
        _ => (0.0, 0.0),
    };
    let horizontal = cross(bar.axis, gravity);
    let hn = dot(horizontal, horizontal).sqrt().max(f64::MIN_POSITIVE);
    let hz = [horizontal[0] / hn, horizontal[1] / hn, horizontal[2] / hn];
    (
        0.5 * (w * dot(bar.local_y, hz).abs() + h * dot(bar.local_z, hz).abs()),
        0.5 * (w * dot(bar.local_y, gravity).abs() + h * dot(bar.local_z, gravity).abs()),
    )
}

/// Viga com eixo no plano da laje (paralela a ela): área em planta da seção
/// dentro do material vezes a altura comum com a espessura. O centro é o
/// meio do trecho flexível; a dedução é uniforme nele. Seção não retangular
/// que ocupa a laje (pela caixa envolvente) não é deduzida: `UnknownShape`.
pub(crate) fn beam_in_slab(bar: &Bar<'_>, slab: &Slab<'_>, gravity: V3) -> Overlap {
    if dot(bar.axis, slab.frame.normal()).abs() > AXIS_COSINE_TOLERANCE {
        return Overlap::Inclined;
    }
    let (half_w, half_h) = section_half_extents(bar, gravity);
    let (a, d0) = local(slab.frame, bar.ends[0]);
    let (b, _) = local(slab.frame, bar.ends[1]);
    let t = slab.thickness_m;
    let height = ((d0 + half_h).min(t / 2.0) - (d0 - half_h).max(-t / 2.0)).max(0.0);
    let d = [b[0] - a[0], b[1] - a[1]];
    let l = d[0].hypot(d[1]);
    if height <= 0.0 || l <= 0.0 || half_w <= 0.0 {
        return Overlap::None;
    }
    let p = [-d[1] / l * half_w, d[0] / l * half_w];
    let rect = [
        [a[0] - p[0], a[1] - p[1]],
        [b[0] - p[0], b[1] - p[1]],
        [b[0] + p[0], b[1] + p[1]],
        [a[0] + p[0], a[1] + p[1]],
    ];
    let plan = inside_material(slab, &rect);
    if plan <= 0.0 {
        return Overlap::None;
    }
    if !matches!(bar.shape, Some(SectionShape::Rectangle { .. })) {
        return Overlap::UnknownShape;
    }
    Overlap::Volume {
        volume_m3: plan * height,
        fraction: plan / (2.0 * half_w * l),
        length_m: height,
        distance_m: bar.length / 2.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rigid_zone_counts_only_the_axial_component() {
        // Offset de 0,3 m inclinado 45° em relação ao eixo: 0,3·cos 45°.
        let s = 0.3 / 2.0_f64.sqrt();
        let length = rigid_zone_length([s, 0.0, s], [0.0, 0.0, 1.0]);
        assert!((length - s).abs() < 1e-15);
        assert!((rigid_zone_length([0.2, 0.0, 0.0], [0.0, 0.0, 1.0])).abs() < 1e-15);
    }

    #[test]
    fn linked_members_are_represented_only_by_their_surface() {
        let (slab, beam, other) = (Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3));
        let map = surface_represented_members(
            [(slab, beam), (Uuid::from_u128(9), other)],
            &BTreeSet::from([slab]),
            &BTreeSet::from([beam, other]),
        );
        assert_eq!(map, BTreeMap::from([(beam, slab)]));
    }
}
