//! PRU-049: paredes e pilares-parede. Resultantes de corte da casca (N, V e
//! M no plano, M e V fora do plano) integradas ao longo de um corte
//! declarado, seção do corte verificada com a capacidade das seções de
//! concreto, cortante no plano, esbeltez e tensão de borda. O sistema de
//! paredes moldadas no local não é substituído por esta verificação.
use super::concrete::{ConcreteBasis, ULTIMATE, basis, strength_hypotheses};
use super::context::{Context, Step, refused, stop};
use super::slab::wall_cut;
use super::{Body, CheckDetail};
use prumo_domain::checks::{SlabStrip, WallInput};
use prumo_mechanics::concrete::{Bar, Forces, Section, SectionGeometry};
use prumo_mechanics::verification::{CheckState, Verification};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WallResultant {
    pub combination: String,
    /// Tração positiva (N).
    pub axial_n: f64,
    /// Cortante no plano (N).
    pub shear_n: f64,
    /// Momento no plano em torno do centro do corte, positivo alongando o
    /// lado final do corte (N·m).
    pub in_plane_nm: f64,
    /// Momento fora do plano usado, com a excentricidade mínima, positivo
    /// alongando a face +z (N·m).
    pub out_of_plane_nm: f64,
    pub out_of_plane_shear_n: f64,
    pub utilisation: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WallCutResult {
    pub name: String,
    pub length_m: f64,
    /// Concreto ao longo do corte, sem as aberturas.
    pub solid_m: Vec<[f64; 2]>,
    pub centre_m: f64,
    pub thickness_m: f64,
    pub slenderness: f64,
    pub resultants: Vec<WallResultant>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WallDetail {
    pub basis: ConcreteBasis,
    pub surface: String,
    pub cuts: Vec<WallCutResult>,
}

pub(super) fn run(cx: &Context<'_>, c: &WallInput) -> Step<Body> {
    if c.cast_in_place_system {
        return stop(
            CheckState::OutOfDomain,
            "Parede de sistema de paredes moldadas no local: a verificação própria do sistema (juntas, encontros, telas e reforços) não está implementada, e a de pilar-parede isolado não a substitui.",
        );
    }
    let (input, basis) = basis(cx, c.concrete_id)?;
    cx.requires(c.rule_id, &ULTIMATE, "de estado limite último")?;
    if cx.second_order.is_some() {
        return stop(
            CheckState::OutOfDomain,
            "Cascas não entram na segunda ordem: a parede usa a primeira ordem e a esbeltez local é verificada à parte.",
        );
    }
    let combined = cx.responses(c.rule_id, false)?;
    let fcd = basis.strengths.design_pa;
    let fyd = input.steel.design_pa();
    let mut verifications = Vec::new();
    let mut cuts = Vec::new();
    let mut surface = String::new();
    for k in &c.cuts {
        cx.alive()?;
        let strip = SlabStrip {
            name: k.name.clone(),
            start_m: k.start_m,
            end_m: k.end_m,
            edge_band_m: None,
            opening_trimmer_m2: None,
        };
        let w = wall_cut(cx, c.surface_id, &strip, &combined.responses)?;
        surface = w.surface.clone();
        let t = w.thickness_m;
        let element = format!("{} / {}", w.surface, k.name);
        if w.resultants.is_empty() {
            return stop(CheckState::IncompleteData, "Regra sem combinações.");
        }
        // Corte horizontal numa parede vertical: esbeltez, excentricidade e
        // armadura horizontal só têm sentido assim.
        let length = |x: [f64; 3]| (x[0] * x[0] + x[1] * x[1] + x[2] * x[2]).sqrt();
        if w.direction[2].abs() > 1.0e-3 * length(w.direction)
            || w.normal[2].abs() > 1.0e-3 * length(w.normal)
        {
            return stop(
                CheckState::OutOfDomain,
                format!(
                    "Corte '{}': a verificação de parede pede parede vertical e corte horizontal.",
                    k.name
                ),
            );
        }
        // Resultantes parciais não representam a seção: as duas pontas
        // ficam sobre o contorno ou a borda de uma abertura.
        if !w.ends_on_edge.iter().all(|e| *e) {
            return stop(
                CheckState::IncompleteData,
                format!(
                    "Corte '{}': as duas pontas precisam estar no contorno da parede ou na borda de uma abertura.",
                    k.name
                ),
            );
        }
        // Seção do corte: retângulo L × t sem as aberturas, barras na
        // posição declarada. Eixos da seção: y ao longo do corte, z na
        // normal da parede.
        let (low, high) = (-t / 2.0, t / 2.0);
        let outline = vec![
            [0.0, low],
            [w.length_m, low],
            [w.length_m, high],
            [0.0, high],
        ];
        let mut gaps = Vec::new();
        let mut at = 0.0;
        for s in &w.solid {
            if s[0] > at + 1.0e-9 {
                gaps.push([at, s[0]]);
            }
            at = s[1];
        }
        if at < w.length_m - 1.0e-9 {
            gaps.push([at, w.length_m]);
        }
        // Barra fora do concreto (no vão, rente às bordas ou além das
        // pontas) é recusada por `Section::new`.
        // Cobrimento de cada barra até a face mais próxima, sobreposição e
        // espaçamento ao longo do corte em cada face.
        let cover = basis.durability.nominal_cover_m.value;
        // Na espessura, a armadura horizontal fica por fora das verticais;
        // ao longo do corte, conta a borda do trecho de concreto.
        let least = k
            .bars
            .iter()
            .map(|b| {
                let across =
                    t / 2.0 - b.offset_m.abs() - b.diameter_m / 2.0 - k.horizontal_diameter_m;
                let along = w
                    .solid
                    .iter()
                    .find(|s| b.position_m >= s[0] && b.position_m <= s[1])
                    .map_or(f64::NEG_INFINITY, |s| {
                        (b.position_m - s[0]).min(s[1] - b.position_m) - b.diameter_m / 2.0
                    });
                across.min(along)
            })
            .fold(f64::INFINITY, f64::min);
        verifications.push(
            Verification::at_least(
                &format!("cobrimento {}", k.name),
                &element,
                "",
                least,
                cover,
                "m",
                "menor de t/2 − |afastamento| − φ/2 − φh e da distância à borda do trecho menos φ/2",
            )
            .by(&basis.durability.nominal_cover_m),
        );
        let overlap = k.bars.iter().enumerate().any(|(i, a)| {
            k.bars[i + 1..].iter().any(|b| {
                (a.position_m - b.position_m).hypot(a.offset_m - b.offset_m)
                    < 0.5 * (a.diameter_m + b.diameter_m)
            })
        });
        if overlap {
            return stop(
                CheckState::IncompleteData,
                format!("Corte '{}': barras sobrepostas.", k.name),
            );
        }
        for (face, positive) in [("+z", true), ("-z", false)] {
            let mut at: Vec<f64> = k
                .bars
                .iter()
                // Camada central (afastamento nulo) serve às duas faces.
                .filter(|b| b.offset_m.abs() < 1.0e-9 || (b.offset_m > 0.0) == positive)
                .map(|b| b.position_m)
                .collect();
            at.sort_by(f64::total_cmp);
            // Vãos do concreto sem barra contam a partir das bordas: cada
            // trecho de concreto precisa de barras até a distância máxima
            // de cada extremo (metade do espaçamento).
            let mut worst: f64 = 0.0;
            for s in &w.solid {
                let inside: Vec<f64> = at
                    .iter()
                    .copied()
                    .filter(|x| *x >= s[0] && *x <= s[1])
                    .collect();
                if inside.is_empty() {
                    worst = f64::INFINITY;
                    continue;
                }
                worst = worst
                    .max(2.0 * (inside[0] - s[0]))
                    .max(2.0 * (s[1] - inside[inside.len() - 1]));
                for p in inside.windows(2) {
                    worst = worst.max(p[1] - p[0]);
                }
            }
            verifications.push(
                Verification::at_most(
                    &format!("espaçamento das barras {} face {face}", k.name),
                    &element,
                    "",
                    worst,
                    c.maximum_bar_spacing_m.value,
                    "m",
                    "maior vão entre barras da face; junto às bordas, o dobro da distância à borda",
                )
                .by(&c.maximum_bar_spacing_m),
            );
        }
        let geometry = SectionGeometry {
            outline_m: outline,
            // A seção aceita uma só borda externa: o vão do corte fica como
            // abertura com lâminas de 1e-6·t nas faces, de área desprezível.
            openings_m: gaps
                .iter()
                .map(|g| {
                    let (a, b) = (low + 1.0e-6 * t, high - 1.0e-6 * t);
                    vec![[g[0], a], [g[1], a], [g[1], b], [g[0], b]]
                })
                .collect(),
            bars: k
                .bars
                .iter()
                .map(|b| Bar {
                    y_m: b.position_m,
                    z_m: b.offset_m,
                    diameter_m: b.diameter_m,
                })
                .collect(),
            deduct_bar_area: false,
        };
        let section =
            Section::new(geometry, &input.concrete, &input.steel).map_err(|e| refused(&e))?;
        let solid: f64 = w.solid.iter().map(|s| s[1] - s[0]).sum();
        let area = solid * t;
        let inertia: f64 = w
            .solid
            .iter()
            .map(|s| {
                let l = s[1] - s[0];
                let m = 0.5 * (s[0] + s[1]) - w.centre_m;
                t * (l.powi(3) / 12.0 + l * m * m)
            })
            .sum();
        let reach = w
            .solid
            .iter()
            .flat_map(|s| [s[0], s[1]])
            .map(|s| (s - w.centre_m).abs())
            .fold(0.0, f64::max);
        let slenderness = k.effective_height_m.value * 12.0_f64.sqrt() / t;
        verifications.push(
            Verification::at_most(
                &format!("esbeltez {}", k.name),
                &element,
                "",
                slenderness,
                c.slenderness_limit.value,
                "",
                "le·√12/t com a altura efetiva declarada",
            )
            .by(&c.slenderness_limit),
        );
        if slenderness > c.local_second_order_limit.value {
            verifications.push(Verification::blocked(
                &format!("segunda ordem local {}", k.name),
                &element,
                "",
                CheckState::OutOfDomain,
                format!(
                    "Esbeltez {slenderness:.1} acima de {:.1}: os efeitos locais de segunda ordem da parede não são calculados e não desaparecem no resultado global.",
                    c.local_second_order_limit.value
                ),
            ));
        }
        let lever = c.shear_length_factor.value * solid;
        let shear_rd = (c.shear_concrete_pa.value + k.horizontal_steel_ratio * fyd) * t * lever;
        let strut_rd = c.strut_factor.value * fcd * t * lever;
        let mut resultants = Vec::new();
        for (i, r) in w.resultants.iter().enumerate() {
            let combination = combined.usage.combinations[i].id.clone();
            // Compressão com a excentricidade mínima fora do plano, no
            // sentido do momento calculado (positivo se nulo).
            let minimum = (-r[0]).max(0.0) * c.minimum_eccentricity_m.value;
            let out_of_plane = if r[3].abs() >= minimum {
                r[3]
            } else if r[3] < 0.0 {
                -minimum
            } else {
                minimum
            };
            let demand = Forces {
                n: r[0],
                my: out_of_plane,
                mz: -r[2],
            };
            let capacity = section.capacity(demand).map_err(|e| refused(&e))?;
            let mut v = Verification::at_most(
                &format!("flexocompressão {}", k.name),
                &element,
                &combination,
                capacity.utilisation,
                1.0,
                "",
                "resultantes do corte da casca na seção do corte, N, M no plano e M fora do plano juntos",
            );
            v.utilisation = Some(capacity.utilisation);
            verifications.push(v);
            verifications.push(
                Verification::at_most(
                    &format!("cortante no plano {}", k.name),
                    &element,
                    &combination,
                    r[1].abs(),
                    shear_rd,
                    "N",
                    "(τc + ρh·fyd)·t·k·L, L do concreto no corte",
                )
                .by(&c.shear_concrete_pa),
            );
            verifications.push(
                Verification::at_most(
                    &format!("biela no plano {}", k.name),
                    &element,
                    &combination,
                    r[1].abs(),
                    strut_rd,
                    "N",
                    "fator·fcd·t·k·L",
                )
                .by(&c.strut_factor),
            );
            verifications.push(
                Verification::at_most(
                    &format!("cortante fora do plano {}", k.name),
                    &element,
                    &combination,
                    r[4].abs(),
                    c.shear_concrete_pa.value * t * solid,
                    "N",
                    "τc·t·L sem armadura transversal, L do concreto no corte",
                )
                .by(&c.shear_concrete_pa),
            );
            // Tensão elástica de compressão na borda do corte.
            let edge = -r[0] / area + r[2].abs() * reach / inertia;
            let limit = c.edge_stress_factor.value * fcd;
            if edge > limit {
                verifications.push(Verification::blocked(
                    &format!("região de borda {}", k.name),
                    &element,
                    &combination,
                    CheckState::IncompleteData,
                    format!(
                        "Tensão elástica de borda {:.2} MPa acima de {:.2} MPa: a região de borda pede elemento de contorno, não verificado.",
                        edge / 1e6,
                        limit / 1e6
                    ),
                ));
            } else {
                verifications.push(
                    Verification::at_most(
                        &format!("região de borda {}", k.name),
                        &element,
                        &combination,
                        edge.max(0.0),
                        limit,
                        "Pa",
                        "−N/A + |M|·y/I na seção bruta do corte",
                    )
                    .by(&c.edge_stress_factor),
                );
            }
            resultants.push(WallResultant {
                combination,
                axial_n: r[0],
                shear_n: r[1],
                in_plane_nm: r[2],
                out_of_plane_nm: out_of_plane,
                out_of_plane_shear_n: r[4],
                utilisation: capacity.utilisation,
            });
        }
        cuts.push(WallCutResult {
            name: k.name.clone(),
            length_m: w.length_m,
            solid_m: w.solid.clone(),
            centre_m: w.centre_m,
            thickness_m: t,
            slenderness,
            resultants,
        });
    }
    let mut hypotheses = strength_hypotheses(&basis);
    hypotheses.extend([
        "Resultantes do corte: forças e momentos nodais da casca integrados ao longo do corte, lineares por triângulo da malha; o momento no plano é tomado no centro do concreto do corte.".into(),
        "Seção do corte: retângulo comprimento × espessura sem as aberturas, barras declaradas (um vão do corte fica como abertura com lâminas de 1e-6·t nas faces); N, M no plano e M fora do plano verificados juntos pela capacidade das seções de concreto; o momento fora do plano é ao menos a compressão vezes a excentricidade mínima declarada.".into(),
        "Cortante no plano: (τc + ρh·fyd)·t·k·L e biela fator·fcd·t·k·L, parâmetros declarados. Tensão de borda elástica acima do limite deixa a região de borda sem verificação (elemento de contorno não implementado).".into(),
        "Armadura: cobrimento da barra mais externa contra o nominal da durabilidade, espaçamento máximo declarado em cada face (junto às bordas, o dobro da distância à borda) e barras sobrepostas recusadas; barras com afastamento nulo servem às duas faces; o cobrimento desconta a bitola horizontal declarada e mede também até as bordas do trecho de concreto.".into(),
        "Corte com as duas pontas no contorno ou na borda de uma abertura; parede vertical e corte horizontal. Cortante fora do plano: τc·t·L sem armadura transversal.".into(),
        "Esbeltez le·√12/t com altura efetiva declarada; acima do limite da segunda ordem local a verificação fica fora do domínio nessa parte.".into(),
        "Não incluídos: núcleos com várias paredes numa só seção, vigas de acoplamento, torção de núcleos, ligação parede-laje, sistema de paredes moldadas no local.".into(),
    ]);
    Ok(Body {
        verifications,
        hypotheses,
        rules: vec![combined.usage.clone()],
        detail: CheckDetail::Wall(Box::new(WallDetail {
            basis,
            surface,
            cuts,
        })),
    })
}
