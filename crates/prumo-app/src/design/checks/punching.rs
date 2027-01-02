//! PRU-047: punção no encontro de um pilar com a laje. Demanda: esforços do
//! pilar na extremidade que toca a laje, em cada combinação da regra, com a
//! força normal à laje e os momentos no plano dela. Perímetros do modelo
//! (bordas e aberturas da superfície), parâmetros de resistência declarados.
use super::concrete::{ConcreteBasis, ULTIMATE, basis, strength_hypotheses};
use super::context::{Context, Step, V3, dot, refused, stop};
use super::slab::record;
use super::{Body, CheckDetail};
use prumo_domain::checks::{MemberEnd, PunchingInput};
use prumo_mechanics::punching::{
    ConcreteShare, LoadedArea, Perimeter, Plan, SteelShare, perimeter, stress,
};
use prumo_mechanics::verification::{CheckState, Verification};
use serde::{Deserialize, Serialize};

/// Afastamento admitido entre o nó do pilar e o plano médio da laje (m).
const PLANE: f64 = 1.0e-3;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PunchingDemand {
    pub combination: String,
    /// Força normal à laje transmitida pelo pilar (N, valor absoluto).
    pub shear_n: f64,
    /// Momentos transmitidos em torno dos eixos x e y da laje (N·m), no
    /// centro do pilar.
    pub moments_nm: [f64; 2],
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PerimeterResult {
    pub name: String,
    pub distance_m: f64,
    pub effective_depth_m: f64,
    pub geometry: Perimeter,
    pub combination: String,
    /// Momentos levados ao centróide do perímetro (N·m).
    pub moments_nm: [f64; 2],
    pub stress_pa: f64,
    pub resistance_pa: f64,
    pub reinforced: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PunchingDetail {
    pub basis: ConcreteBasis,
    pub surface: String,
    /// Centro do pilar nas coordenadas da laje.
    pub column_centre_m: [f64; 2],
    pub demands: Vec<PunchingDemand>,
    pub face: PerimeterResult,
    pub perimeters: Vec<PerimeterResult>,
}

pub(super) fn run(cx: &Context<'_>, c: &PunchingInput) -> Step<Body> {
    let (input, basis) = basis(cx, c.concrete_id)?;
    cx.requires(c.rule_id, &ULTIMATE, "de estado limite último")?;
    let record = record(cx, c.surface_id, false)?;
    let spec = &record.surface;
    let bar = cx.bar(c.member_id)?;
    let (node, x) = match c.member_end {
        MemberEnd::Start => (bar.start, 0.0),
        MemberEnd::End => (bar.end, bar.length),
    };
    let frame = &spec.frame;
    let o = frame.origin_m.as_array();
    let (u, v, n) = (frame.u, frame.v, frame.normal());
    let d = [node[0] - o[0], node[1] - o[1], node[2] - o[2]];
    if dot(d, n).abs() > PLANE {
        return stop(
            CheckState::IncompleteData,
            format!(
                "A extremidade do pilar está a {:.4} m do plano médio da laje '{}'.",
                dot(d, n).abs(),
                spec.name
            ),
        );
    }
    let centre = [dot(d, u), dot(d, v)];
    // A demanda é a de uma só barra: outra barra no mesmo nó (pilar
    // contínuo, viga) dividiria a força e o momento transmitidos pela laje.
    // Até existir a demanda pelo equilíbrio do nó, fica fora do domínio.
    let node_id = &bar.nodes[usize::from(c.member_end == MemberEnd::End)];
    let member_key = c.member_id.to_string();
    let others: Vec<&str> = cx
        .linear
        .members
        .iter()
        .filter(|m| m.id != member_key && (&m.start_node == node_id || &m.end_node == node_id))
        .map(|m| m.id.as_str())
        .collect();
    if !others.is_empty() {
        return stop(
            CheckState::OutOfDomain,
            format!(
                "Outras barras chegam ao nó do pilar ({}); a demanda pelo equilíbrio do nó não está implementada e a de uma só barra subestimaria a punção.",
                others.join(", ")
            ),
        );
    }
    let region = record
        .region
        .as_ref()
        .map(|r| r.id.to_string())
        .unwrap_or_default();
    if !cx
        .linear
        .shells
        .iter()
        .any(|s| s.region == region && s.nodes.iter().any(|n| n == node_id))
    {
        return stop(
            CheckState::IncompleteData,
            format!(
                "O nó do pilar não pertence à malha da laje '{}'.",
                spec.name
            ),
        );
    }
    // A barra precisa ser um pilar: eixo próximo da normal da laje.
    if dot(bar.axes[0], n).abs() < 0.9 {
        return stop(
            CheckState::OutOfDomain,
            "A barra não é perpendicular à laje (inclinação maior que cerca de 25°).",
        );
    }
    let h = spec.thickness_m;
    if c.face_effective_depth_m >= h || c.perimeters.iter().any(|p| p.effective_depth_m >= h) {
        return stop(
            CheckState::IncompleteData,
            format!("Altura útil igual ou maior que a espessura da laje ({h:.3} m)."),
        );
    }
    if c.reinforcement.is_some() {
        let armed = c
            .perimeters
            .iter()
            .filter(|p| p.reinforced)
            .map(|p| p.distance_m)
            .fold(f64::NEG_INFINITY, f64::max);
        let outside = c
            .perimeters
            .iter()
            .any(|p| !p.reinforced && p.distance_m > armed);
        if !outside {
            return stop(
                CheckState::IncompleteData,
                "Com armadura de punção, declare um perímetro sem armadura mais afastado que todos os armados.",
            );
        }
    }
    let plan = Plan {
        outline: spec.outline.iter().map(|p| [p.x_m, p.y_m]).collect(),
        openings: spec
            .openings
            .iter()
            .map(|o| o.outline.iter().map(|p| [p.x_m, p.y_m]).collect())
            .collect(),
    };
    let reach = c.opening_reach_m.value;
    let face_geometry = perimeter(
        &LoadedArea {
            centre_m: centre,
            size_m: c.column_size_m,
        },
        0.0,
        reach,
        &plan,
    )
    .map_err(|e| refused(&e))?;
    let geometries = c
        .perimeters
        .iter()
        .map(|p| {
            perimeter(
                &LoadedArea {
                    centre_m: centre,
                    size_m: p.loaded_size_m,
                },
                p.distance_m,
                reach,
                &plan,
            )
            .map_err(|e| refused(&e))
        })
        .collect::<Step<Vec<_>>>()?;
    // Esforços do pilar na extremidade da laje, nos eixos globais e depois
    // nos da laje.
    let combined = cx.responses(c.rule_id, false)?;
    let member = c.member_id.to_string();
    let mut demands = Vec::new();
    for (k, r) in combined.responses.iter().enumerate() {
        let Some(f) = r.at(&member, x) else {
            return stop(
                CheckState::IncompleteData,
                "O pilar não tem esforços na combinação.",
            );
        };
        let [ex, ey, ez] = bar.axes;
        let force: V3 = std::array::from_fn(|i| f[0] * ex[i] + f[1] * ey[i] + f[2] * ez[i]);
        let moment: V3 = std::array::from_fn(|i| f[3] * ex[i] + f[4] * ey[i] + f[5] * ez[i]);
        demands.push(PunchingDemand {
            combination: combined.usage.combinations[k].id.clone(),
            shear_n: dot(force, n).abs(),
            moments_nm: [dot(moment, u).abs(), dot(moment, v).abs()],
        });
    }
    let k = [c.moment_factor[0].value, c.moment_factor[1].value];
    let fcd = basis.strengths.design_pa;
    let share = ConcreteShare {
        coefficient: c.concrete.coefficient.value,
        size_depth_m: c.concrete.size_depth_m.value,
        size_maximum: c.concrete.size_maximum.value,
        ratio_maximum: c.concrete.ratio_maximum.value,
    };
    let steel = c.reinforcement.as_ref().map(|r| SteelShare {
        area_per_row_m2: r.area_per_row_m2,
        radial_spacing_m: r.radial_spacing_m,
        angle_deg: r.angle_deg,
        concrete_factor: r.concrete_factor.value,
        steel_factor: r.steel_factor.value,
        stress_pa: input.steel.design_pa().min(r.maximum_stress_pa.value),
    });
    let element = format!("{} / pilar {}", spec.name, c.member_id);
    let mut verifications = Vec::new();
    // Momento levado do centro do pilar ao centróide do perímetro: a força
    // normal excêntrica soma V·e.
    let shifted = |g: &Perimeter, d: &PunchingDemand| {
        let e = [g.centroid_m[0] - centre[0], g.centroid_m[1] - centre[1]];
        // Sinais não somados: |M| + V·|e| (a favor da segurança).
        [
            d.moments_nm[0] + d.shear_n * e[1].abs(),
            d.moments_nm[1] + d.shear_n * e[0].abs(),
        ]
    };
    let governing =
        |g: &Perimeter,
         depth: f64,
         resistance: f64,
         name: &str,
         verifications: &mut Vec<Verification>,
         reference: Option<&prumo_mechanics::declared::Coefficient>| {
            let mut worst: Option<(usize, [f64; 2], f64)> = None;
            for (i, d) in demands.iter().enumerate() {
                let m = shifted(g, d);
                let t = stress(d.shear_n, m, g, depth, k);
                let mut v = Verification::at_most(
                    name,
                    &element,
                    &d.combination,
                    t,
                    resistance,
                    "Pa",
                    "τ = V/(u·d)·(1 + Σ k·|M|·u/(V·W)), perímetro do modelo",
                );
                if let Some(c) = reference {
                    v = v.by(c);
                }
                verifications.push(v);
                if worst.is_none_or(|w| t > w.2) {
                    worst = Some((i, m, t));
                }
            }
            worst
        };
    // Biela no contorno do pilar: sempre verificada, com ou sem armadura.
    let strut = c.strut_factor.value * fcd;
    let w = governing(
        &face_geometry,
        c.face_effective_depth_m,
        strut,
        "biela no contorno do pilar",
        &mut verifications,
        Some(&c.strut_factor),
    );
    let face = PerimeterResult {
        name: "contorno do pilar".into(),
        distance_m: 0.0,
        effective_depth_m: c.face_effective_depth_m,
        combination: w
            .map(|w| demands[w.0].combination.clone())
            .unwrap_or_default(),
        moments_nm: w.map_or([0.0; 2], |w| w.1),
        stress_pa: w.map_or(0.0, |w| w.2),
        resistance_pa: strut,
        reinforced: false,
        geometry: face_geometry,
    };
    let mut results = Vec::new();
    for (p, g) in c.perimeters.iter().zip(geometries) {
        let concrete = share.resistance_pa(
            p.effective_depth_m,
            p.steel_ratio,
            basis.strengths.characteristic_pa,
        );
        let (resistance, name) = match (p.reinforced, &steel) {
            (true, Some(s)) => (
                s.resistance_pa(concrete, p.effective_depth_m, g.length_m),
                format!("punção {} com armadura", p.name),
            ),
            (true, None) => {
                verifications.push(Verification::blocked(
                    &format!("punção {}", p.name),
                    &element,
                    "",
                    CheckState::IncompleteData,
                    "Perímetro marcado como armado sem armadura de punção declarada.",
                ));
                continue;
            }
            (false, _) => (concrete, format!("punção {}", p.name)),
        };
        let w = governing(
            &g,
            p.effective_depth_m,
            resistance,
            &name,
            &mut verifications,
            Some(&c.concrete.coefficient),
        );
        results.push(PerimeterResult {
            name: p.name.clone(),
            distance_m: p.distance_m,
            effective_depth_m: p.effective_depth_m,
            combination: w
                .map(|w| demands[w.0].combination.clone())
                .unwrap_or_default(),
            moments_nm: w.map_or([0.0; 2], |w| w.1),
            stress_pa: w.map_or(0.0, |w| w.2),
            resistance_pa: resistance,
            reinforced: p.reinforced,
            geometry: g,
        });
    }
    let mut hypotheses = strength_hypotheses(&basis);
    hypotheses.extend([
        "Perímetros: curva a distância declarada do retângulo carregado (cantos arredondados), sem os trechos fora da laje ou sobre o contorno (bordas livres), sem os trechos dentro de aberturas e sem a sombra radial, vista do centro do pilar, das aberturas mais próximas da face do pilar que o alcance declarado; a borda e o canto nunca recebem o perímetro de um pilar interno.".into(),
        "Demanda: força normal à laje e momentos no plano dela na extremidade do pilar, por combinação, só quando nenhuma outra barra chega ao nó; a carga dentro do perímetro não é descontada (a favor da segurança). Momento levado ao centróide do perímetro como |M| + V·|e|, sem compensação de sinais.".into(),
        "τ = V/(u·d)·(1 + Σ k·|M|·u/(V·W)), W = ∫|e|·dl no perímetro real; resistência sem armadura C·min(1 + √(d₀/d), k_max)·(100·ρ·fck)^(1/3) e com armadura a·τc + b·(d/sr)·Asw·fyw·sen α/(u·d), todos os parâmetros declarados.".into(),
        "A biela no contorno do pilar é verificada sempre: a armadura de punção não eleva esse limite.".into(),
        "Não incluídos: capitel ou ábaco como geometria da laje (declarados como perímetros), protensão, punção excêntrica em fundações, detalhamento da armadura de punção.".into(),
    ]);
    Ok(Body {
        verifications,
        hypotheses,
        rules: vec![combined.usage.clone()],
        detail: CheckDetail::Punching(Box::new(PunchingDetail {
            basis,
            surface: spec.name.clone(),
            column_centre_m: centre,
            demands,
            face,
            perimeters: results,
        })),
    })
}
