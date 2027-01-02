//! PRU-050: regiões descontínuas por bielas e tirantes. O modelo é declarado
//! no plano da peça; as cargas são as forças das extremidades de barras
//! analíticas nos nós, em cada combinação. A treliça isostática é resolvida
//! pelo equilíbrio dos nós e cada biela, tirante, nó, ângulo e ancoragem é
//! verificado com parâmetros declarados.
use super::concrete::{ConcreteBasis, ULTIMATE, basis, strength_hypotheses};
use super::context::{Context, Step, dot, refused, stop};
use super::{Body, CheckDetail};
use prumo_domain::checks::{MemberEnd, StmRole, StmSource, StmSupport, StrutShape, StrutTieInput};
use prumo_mechanics::strut_tie::{
    Support, anchorage_length, distance, in_concrete, segment_in_concrete, solve,
};
use prumo_mechanics::verification::{CheckState, Verification};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Distância admitida entre a extremidade da barra analítica e o nó (m).
const PLACE: f64 = 1.0e-3;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StmCombination {
    pub combination: String,
    /// Carga em cada nó no plano (N).
    pub loads_n: Vec<[f64; 2]>,
    /// Tração positiva, na ordem das barras (N).
    pub forces_n: Vec<f64>,
    /// Reação nos nós apoiados, na ordem dos nós (N).
    pub reactions_n: Vec<(String, [f64; 2])>,
    pub residual_n: f64,
    /// Tipo de cada nó nesta combinação: CCC, CCT ou CTT.
    pub node_kinds: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StrutTieDetail {
    pub basis: ConcreteBasis,
    pub members: Vec<String>,
    pub nodes: Vec<String>,
    pub combinations: Vec<StmCombination>,
}

pub(super) fn run(cx: &Context<'_>, c: &StrutTieInput) -> Step<Body> {
    let (input, basis) = basis(cx, c.concrete_id)?;
    cx.requires(c.rule_id, &ULTIMATE, "de estado limite último")?;
    let fcd = basis.strengths.design_pa;
    let fyd = input.steel.design_pa();
    let t = c.thickness_m;
    let index = |name: &str| c.nodes.iter().position(|n| n.name == name);
    let nodes: Vec<[f64; 2]> = c.nodes.iter().map(|n| n.position_m).collect();
    let members: Vec<[usize; 2]> = c
        .members
        .iter()
        .map(|m| {
            [
                index(&m.nodes[0]).unwrap_or(0),
                index(&m.nodes[1]).unwrap_or(0),
            ]
        })
        .collect();
    // Geometria: nós e barras inteiros no concreto (dentro ou na borda do
    // contorno, fora do interior das aberturas).
    for (n, p) in c.nodes.iter().zip(&nodes) {
        if !in_concrete(&c.outline, &c.openings, *p, PLACE) {
            return stop(
                CheckState::IncompleteData,
                format!("Nó '{}' fora do concreto da peça.", n.name),
            );
        }
    }
    for (m, [a, b]) in c.members.iter().zip(&members) {
        if !segment_in_concrete(&c.outline, &c.openings, nodes[*a], nodes[*b], PLACE) {
            return stop(
                CheckState::IncompleteData,
                format!(
                    "Barra '{}' sai do concreto ou atravessa uma abertura: o modelo precisa contorná-la.",
                    m.name
                ),
            );
        }
    }
    let supports: Vec<(usize, Support)> = c
        .nodes
        .iter()
        .enumerate()
        .filter_map(|(i, n)| {
            n.support.map(|s| {
                (
                    i,
                    match s {
                        StmSupport::Pin {} => Support::Pin,
                        StmSupport::Roller { direction } => Support::Roller { direction },
                    },
                )
            })
        })
        .collect();
    let f = &c.frame;
    let normal = [
        f.u[1] * f.v[2] - f.u[2] * f.v[1],
        f.u[2] * f.v[0] - f.u[0] * f.v[2],
        f.u[0] * f.v[1] - f.u[1] * f.v[0],
    ];
    // Ponto global no plano: coordenadas (u, v) e afastamento do plano.
    let project = |point: [f64; 3]| {
        let d = [0, 1, 2].map(|i| point[i] - f.origin_m[i]);
        ([dot(d, f.u), dot(d, f.v)], dot(d, normal))
    };
    let within = |point: [f64; 3]| {
        let (local, off) = project(point);
        off.abs() <= PLACE && in_concrete(&c.outline, &c.openings, local, PLACE)
    };
    let combined = cx.responses(c.rule_id, false)?;
    if combined.responses.is_empty() {
        return stop(CheckState::IncompleteData, "Regra sem combinações.");
    }
    // Completude: toda extremidade de barra analítica de fora da região e
    // todo apoio analítico dentro dela entram como carga.
    let region: Vec<String> = c.region_members.iter().map(Uuid::to_string).collect();
    let declared_end = |id: &str, end: MemberEnd| {
        c.loads.iter().any(|l| {
            matches!(l.source, StmSource::MemberEnd { member_id, member_end }
                if member_id.to_string() == id && member_end == end)
        })
    };
    for (id, bar) in &cx.bars {
        if region.contains(id) {
            continue;
        }
        for (end, point) in [(MemberEnd::Start, bar.start), (MemberEnd::End, bar.end)] {
            if within(point) && !declared_end(id, end) {
                return stop(
                    CheckState::IncompleteData,
                    format!(
                        "A barra analítica {id} chega à região ({}) sem carga declarada: todas as forças que entram na região precisam estar no modelo.",
                        match end {
                            MemberEnd::Start => "início",
                            MemberEnd::End => "fim",
                        }
                    ),
                );
            }
        }
    }
    let positions: std::collections::BTreeMap<String, [f64; 3]> = cx
        .project
        .model
        .analytical_nodes
        .iter()
        .map(|n| (n.id.to_string(), n.position_m.as_array()))
        .collect();
    for id in combined.responses[0].reactions.keys() {
        let declared = c.loads.iter().any(
            |l| matches!(l.source, StmSource::Support { node_id } if node_id.to_string() == *id),
        );
        if positions.get(id).is_some_and(|p| within(*p)) && !declared {
            return stop(
                CheckState::IncompleteData,
                format!(
                    "O apoio analítico do nó {id} fica na região sem carga declarada: a reação dele entra na região."
                ),
            );
        }
    }
    let mut sources = Vec::new();
    for l in &c.loads {
        let node = index(&l.node).unwrap_or(0);
        let (point, origin, outward) = match l.source {
            StmSource::MemberEnd {
                member_id,
                member_end,
            } => {
                let bar = cx.bar(member_id)?;
                let (point, x, sign) = match member_end {
                    MemberEnd::Start => (bar.start, 0.0, 1.0),
                    MemberEnd::End => (bar.end, bar.length, -1.0),
                };
                // Direção da barra a partir do nó, para fora da região.
                let axis = [dot(bar.axes[0], f.u), dot(bar.axes[0], f.v)];
                let size = axis[0].hypot(axis[1]);
                let outward =
                    (size > 1.0e-6).then(|| [sign * axis[0] / size, sign * axis[1] / size]);
                (
                    point,
                    Origin::Member {
                        member: member_id.to_string(),
                        axes: bar.axes,
                        x,
                        sign,
                    },
                    outward,
                )
            }
            StmSource::Support { node_id } => {
                let id = node_id.to_string();
                let Some(point) = positions.get(&id).copied() else {
                    return stop(CheckState::IncompleteData, "Nó analítico inexistente.");
                };
                if !combined.responses[0].reactions.contains_key(&id) {
                    return stop(
                        CheckState::IncompleteData,
                        format!("O nó analítico {id} não tem apoio."),
                    );
                }
                (point, Origin::Support { node: id }, None)
            }
        };
        let (local, off) = project(point);
        let couple = l.couple_node.as_deref().and_then(index);
        // Com binário, o ponto fica no segmento entre os dois nós.
        let gap = match couple {
            Some(q) => distance(nodes[node], nodes[q], local),
            None => (local[0] - nodes[node][0]).hypot(local[1] - nodes[node][1]),
        };
        if off.abs() > PLACE || gap > PLACE {
            return stop(
                CheckState::IncompleteData,
                format!(
                    "O ponto da carga não coincide com o nó '{}' (a {off:.4} m do plano, no plano em ({:.4}; {:.4}) m).",
                    l.node, local[0], local[1]
                ),
            );
        }
        for n in std::iter::once(node).chain(couple) {
            if c.nodes[n].bearing_width_m.is_none() {
                return stop(
                    CheckState::IncompleteData,
                    format!("Nó carregado '{}' sem largura de apoio.", c.nodes[n].name),
                );
            }
        }
        // Excentricidade admitida do momento: 10 % da largura de apoio do
        // nó, ou do braço do binário.
        let reach = match couple {
            Some(q) => (nodes[q][0] - nodes[node][0]).hypot(nodes[q][1] - nodes[node][1]),
            None => c.nodes[node].bearing_width_m.unwrap_or(0.0),
        };
        sources.push(Source {
            node,
            couple,
            reach,
            end: local,
            origin,
            outward,
        });
    }
    let mut verifications = Vec::new();
    let mut results = Vec::new();
    let angle_limit = c.minimum_angle_deg.value;
    for (k, r) in combined.responses.iter().enumerate() {
        cx.alive()?;
        let combination = combined.usage.combinations[k].id.clone();
        let mut loads = vec![[0.0; 2]; nodes.len()];
        // Cargas de cada origem, por nó, para o apoio: (nó, força, puxa).
        let mut applied: Vec<(usize, [f64; 2], bool)> = Vec::new();
        for src in &sources {
            let (force, moment): ([f64; 3], [f64; 3]) = match &src.origin {
                Origin::Member {
                    member,
                    axes,
                    x,
                    sign,
                } => {
                    let Some(e) = r.at(member, *x) else {
                        return stop(
                            CheckState::IncompleteData,
                            "Barra carregadora sem esforços na combinação.",
                        );
                    };
                    // Força da barra sobre o nó: +F(0) no início, −F(L) no fim.
                    let [ex, ey, ez] = *axes;
                    (
                        std::array::from_fn(|i| {
                            sign * (e[0] * ex[i] + e[1] * ey[i] + e[2] * ez[i])
                        }),
                        std::array::from_fn(|i| {
                            sign * (e[3] * ex[i] + e[4] * ey[i] + e[5] * ez[i])
                        }),
                    )
                }
                Origin::Support { node } => {
                    let Some(e) = r.reactions.get(node) else {
                        return stop(
                            CheckState::IncompleteData,
                            "Apoio analítico sem reação na combinação.",
                        );
                    };
                    ([e[0], e[1], e[2]], [e[3], e[4], e[5]])
                }
            };
            let plane = [dot(force, f.u), dot(force, f.v)];
            let size = plane[0].hypot(plane[1]);
            let out = dot(force, normal);
            let in_plane = dot(moment, normal);
            // Só o binário leva o momento no plano; o resto precisa ser
            // pequeno: força fora do plano até 1 %, momento com
            // excentricidade até 10 % da largura de apoio ou do braço.
            let carried = if src.couple.is_some() { in_plane } else { 0.0 };
            let rest: [f64; 3] = std::array::from_fn(|i| moment[i] - carried * normal[i]);
            let m = (rest[0] * rest[0] + rest[1] * rest[1] + rest[2] * rest[2]).sqrt();
            if out.abs() > 0.01 * size + 1.0 || m > 0.1 * src.reach * size + 1.0 {
                return stop(
                    CheckState::OutOfDomain,
                    format!(
                        "Carga no nó '{}' com {:.1} N fora do plano e {:.1} N·m de momento não transmitido: o nó articulado do modelo não os leva.",
                        c.nodes[src.node].name, out, m
                    ),
                );
            }
            let parts: Vec<(usize, [f64; 2])> = match src.couple {
                None => vec![(src.node, plane)],
                Some(q) => {
                    let g = split(nodes[src.node], nodes[q], src.end, plane, in_plane);
                    vec![(src.node, g[0]), (q, g[1])]
                }
            };
            for (n, g) in parts {
                loads[n][0] += g[0];
                loads[n][1] += g[1];
                let size = g[0].hypot(g[1]);
                let pull = src
                    .outward
                    .is_some_and(|o| g[0] * o[0] + g[1] * o[1] > 0.01 * size);
                applied.push((n, g, pull));
            }
        }
        let s = solve(&nodes, &members, &supports, &loads).map_err(|e| refused(&e))?;
        let scale = loads
            .iter()
            .flat_map(|l| l.iter())
            .fold(0.0_f64, |m, v| m.max(v.abs()));
        let tol = 1.0e-9 * scale.max(1.0);
        // Os apoios do modelo só o seguram no lugar: as cargas que entram na
        // região precisam se equilibrar.
        let allowed = c.balance_tolerance.value * scale + 1.0;
        for ((i, _), r) in supports.iter().zip(&s.reactions) {
            let size = r[0].hypot(r[1]);
            if size > allowed {
                return stop(
                    CheckState::IncompleteData,
                    format!(
                        "Reação de {size:.1} N no apoio do modelo em '{}', acima de {allowed:.1} N: as cargas declaradas não se equilibram; falta carga que entra na região ou o peso próprio dela não é pequeno.",
                        c.nodes[*i].name
                    ),
                );
            }
        }
        let mut kinds = Vec::new();
        for (m, (force, [a, b])) in c.members.iter().zip(s.forces.iter().zip(&members)) {
            let name = format!("{} {}", role_name(m.role), m.name);
            match m.role {
                StmRole::Strut => {
                    if *force > tol {
                        verifications.push(Verification::blocked(
                            &name,
                            &m.name,
                            &combination,
                            CheckState::DoesNotSatisfy,
                            format!("Biela tracionada ({force:.1} N): o modelo não representa o caminho das forças; revise-o."),
                        ));
                        continue;
                    }
                    let factor = match m.shape {
                        Some(StrutShape::Bottle) => &c.strut_factor_bottle,
                        _ => &c.strut_factor_prismatic,
                    };
                    let w = m.width_m.unwrap_or(0.0);
                    verifications.push(
                        Verification::at_most(
                            &name,
                            &m.name,
                            &combination,
                            force.abs() / (w * t),
                            factor.value * fcd,
                            "Pa",
                            "|F|/(largura·espessura) contra fator·fcd",
                        )
                        .by(factor),
                    );
                }
                StmRole::Tie => {
                    if *force < -tol {
                        verifications.push(Verification::blocked(
                            &name,
                            &m.name,
                            &combination,
                            CheckState::DoesNotSatisfy,
                            format!("Tirante comprimido ({force:.1} N): o modelo não representa o caminho das forças; revise-o."),
                        ));
                        continue;
                    }
                    let area = m.steel_area_m2.unwrap_or(0.0);
                    verifications.push(Verification::at_most(
                        &name,
                        &m.name,
                        &combination,
                        force.max(0.0),
                        area * fyd,
                        "N",
                        "F contra As·fyd",
                    ));
                    // Ancoragem em cada ponta.
                    for (end, node) in [*a, *b].iter().enumerate() {
                        let label = format!("ancoragem {} em {}", m.name, c.nodes[*node].name);
                        match m.anchorage_m[end] {
                            Some(available) => {
                                let stress = force.max(0.0) / area;
                                let phi = m.bar_diameter_m.unwrap_or(0.0);
                                let bond = c.bond_strength_pa.value;
                                let [share, times, least] = &c.minimum_anchorage;
                                let needed = anchorage_length(phi, stress, bond)
                                    .max(share.value * anchorage_length(phi, fyd, bond))
                                    .max(times.value * phi)
                                    .max(least.value);
                                verifications.push(
                                    Verification::at_least(
                                        &label,
                                        &m.name,
                                        &combination,
                                        available,
                                        needed,
                                        "m",
                                        "ancoragem reta disponível contra φ/4·σs/fbd e os mínimos declarados",
                                    )
                                    .by(&c.bond_strength_pa),
                                );
                            }
                            None => {
                                let other = if end == 0 { *b } else { *a };
                                // Outro tirante em linha que leve toda a força.
                                let continues = c.members.iter().zip(&members).zip(&s.forces).any(
                                    |((o, [p, q]), g)| {
                                        o.role == StmRole::Tie
                                            && o.name != m.name
                                            && (*p == *node || *q == *node)
                                            && *g >= force - tol
                                            && {
                                                let far = if *p == *node { *q } else { *p };
                                                opposite(nodes[*node], nodes[other], nodes[far])
                                            }
                                    },
                                );
                                if !continues {
                                    verifications.push(Verification::blocked(
                                        &label,
                                        &m.name,
                                        &combination,
                                        CheckState::IncompleteData,
                                        "Tirante termina no nó sem ancoragem declarada nem tirante em linha que leve toda a força dele.",
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }
        // Nós: tipo pelos tirantes ativos; bielas, apoio e ângulos.
        for (i, n) in c.nodes.iter().enumerate() {
            let at: Vec<(usize, f64)> = members
                .iter()
                .enumerate()
                .filter(|(_, m)| m[0] == i || m[1] == i)
                .map(|(k, _)| (k, s.forces[k]))
                .filter(|(_, f)| f.abs() > tol)
                .collect();
            let ties = at.iter().filter(|(_, f)| *f > 0.0).count();
            let (kind, factor) = match ties {
                0 => ("CCC", &c.node_factor_ccc),
                1 => ("CCT", &c.node_factor_cct),
                _ => ("CTT", &c.node_factor_ctt),
            };
            kinds.push(kind.to_owned());
            let limit = factor.value * fcd;
            for (k, force) in &at {
                let m = &c.members[*k];
                if m.role == StmRole::Strut && *force < 0.0 {
                    verifications.push(
                        Verification::at_most(
                            &format!("nó {} {kind} biela {}", n.name, m.name),
                            &n.name,
                            &combination,
                            force.abs() / (m.width_m.unwrap_or(0.0) * t),
                            limit,
                            "Pa",
                            "|F| da biela sobre a face do nó contra fator do nó·fcd",
                        )
                        .by(factor),
                    );
                }
            }
            // Cada carga no nó, separada: compressão sobre a largura de
            // apoio; tração só com tirante ativo que a leve.
            // Tirante ativo que puxa o nó contra a carga (ângulo acima de
            // 95° entre o tirante e a carga).
            let tie_against = |g: [f64; 2]| {
                at.iter().any(|(k, f)| {
                    let [p, q] = members[*k];
                    let other = if p == i { q } else { p };
                    let d = [nodes[other][0] - nodes[i][0], nodes[other][1] - nodes[i][1]];
                    c.members[*k].role == StmRole::Tie
                        && *f > 0.0
                        && d[0] * g[0] + d[1] * g[1] < -0.087 * d[0].hypot(d[1]) * g[0].hypot(g[1])
                })
            };
            for (_, g, pull) in applied.iter().filter(|(m, _, _)| *m == i) {
                let size = g[0].hypot(g[1]);
                if size <= tol {
                    continue;
                }
                let name = format!("nó {} {kind} apoio", n.name);
                if *pull {
                    if !tie_against(*g) {
                        verifications.push(Verification::blocked(
                            &name,
                            &n.name,
                            &combination,
                            CheckState::DoesNotSatisfy,
                            format!("Carga de tração de {size:.1} N no nó sem tirante que a leve no sentido oposto: não pode ser apoiada por compressão."),
                        ));
                    }
                    continue;
                }
                let w = n.bearing_width_m.unwrap_or(0.0);
                verifications.push(
                    Verification::at_most(
                        &name,
                        &n.name,
                        &combination,
                        size / (w * t),
                        limit,
                        "Pa",
                        "cada carga sobre a largura de apoio contra fator do nó·fcd",
                    )
                    .by(factor),
                );
            }
            // Menor ângulo entre biela e tirante que chegam ao nó.
            for (p, fp) in &at {
                for (q, fq) in &at {
                    if *fp < 0.0 && *fq > 0.0 {
                        let angle = between(&nodes, members[*p], members[*q], i);
                        verifications.push(
                            Verification::at_least(
                                &format!(
                                    "ângulo {} / {} em {}",
                                    c.members[*p].name, c.members[*q].name, n.name
                                ),
                                &n.name,
                                &combination,
                                angle,
                                angle_limit,
                                "°",
                                "ângulo entre biela e tirante no nó",
                            )
                            .by(&c.minimum_angle_deg),
                        );
                    }
                }
            }
        }
        results.push(StmCombination {
            combination,
            loads_n: loads,
            forces_n: s.forces.clone(),
            reactions_n: supports
                .iter()
                .zip(&s.reactions)
                .map(|((i, _), r)| (c.nodes[*i].name.clone(), *r))
                .collect(),
            residual_n: s.residual_n,
            node_kinds: kinds,
        });
    }
    let mut hypotheses = strength_hypotheses(&basis);
    hypotheses.extend([
        "Modelo de bielas e tirantes declarado no plano da peça, isostático e resolvido só pelo equilíbrio dos nós; o resíduo de cada combinação é informado. Modelo hipostático ou hiperestático é recusado.".into(),
        "Cargas: as forças das extremidades das barras analíticas de fora da região e as reações dos apoios analíticos dentro dela, em cada combinação, no plano; toda extremidade e todo apoio dentro da região precisam estar declarados. Com nó de binário, a força vai metade a cada nó e o momento no plano vira um binário perpendicular ao segmento entre eles. Força fora do plano acima de 1 % ou momento não transmitido com excentricidade acima de 10 % da largura de apoio (ou do braço do binário) deixam a verificação fora do domínio.".into(),
        format!("Equilíbrio: os apoios do modelo só o seguram no lugar; reação acima de {} da maior carga, mais 1 N, indica carga faltando ou peso próprio não desprezível e impede a verificação. As cargas aplicadas diretamente nas barras da própria região não entram.", c.balance_tolerance.value),
        "Biela: |F|/(largura·espessura) contra fator·fcd (prismática ou em garrafa). Tirante: F contra As·fyd. Biela tracionada ou tirante comprimido reprova o modelo.".into(),
        "Nó: tipo CCC, CCT ou CTT pelos tirantes ativos; cada biela sobre a face do nó e cada carga de compressão sobre a largura de apoio contra o fator do nó·fcd; carga que puxa o nó exige tirante ativo que o puxe no sentido oposto; ângulo mínimo entre biela e tirante.".into(),
        "Ancoragem: reta, o maior entre φ/4·σs/fbd e os mínimos declarados (fração do comprimento com fyd, múltiplo da bitola e comprimento absoluto), contra o comprimento disponível declarado; sem comprimento declarado, exige tirante em linha que leve toda a força.".into(),
        "Não incluídos: ganchos e placas de ancoragem, armadura de controle de fissuração em bielas em garrafa, faixa da largura da biela contra o contorno e escadas e marquises como elementos próprios: a quebra de uma escada e a raiz de um balanço entram como regiões de bielas e tirantes.".into(),
    ]);
    Ok(Body {
        verifications,
        hypotheses,
        rules: vec![combined.usage.clone()],
        detail: CheckDetail::StrutTie(Box::new(StrutTieDetail {
            basis,
            members: c.members.iter().map(|m| m.name.clone()).collect(),
            nodes: c.nodes.iter().map(|n| n.name.clone()).collect(),
            combinations: results,
        })),
    })
}

enum Origin {
    Member {
        member: String,
        axes: [[f64; 3]; 3],
        x: f64,
        sign: f64,
    },
    Support {
        node: String,
    },
}

struct Source {
    node: usize,
    couple: Option<usize>,
    reach: f64,
    /// Ponto da carga no plano.
    end: [f64; 2],
    origin: Origin,
    /// Direção da barra para fora da região, no plano: força nesse sentido
    /// puxa o nó.
    outward: Option<[f64; 2]>,
}

/// Força `force` e momento `moment` (em torno da normal, anti-horário no
/// plano u, v) aplicados em `o`, repartidos em p₁ e p₂: metade da força em
/// cada nó e um binário perpendicular ao segmento com o momento restante.
fn split(p1: [f64; 2], p2: [f64; 2], o: [f64; 2], force: [f64; 2], moment: f64) -> [[f64; 2]; 2] {
    let cross = |a: [f64; 2], b: [f64; 2]| a[0] * b[1] - a[1] * b[0];
    let z = (p2[0] - p1[0]).hypot(p2[1] - p1[1]);
    let a = [(p2[0] - p1[0]) / z, (p2[1] - p1[1]) / z];
    let b = [-a[1], a[0]];
    let mid = [(p1[0] + p2[0]) / 2.0 - o[0], (p1[1] + p2[1]) / 2.0 - o[1]];
    let k = (cross(mid, force) - moment) / z;
    [
        [force[0] / 2.0 + k * b[0], force[1] / 2.0 + k * b[1]],
        [force[0] / 2.0 - k * b[0], force[1] / 2.0 - k * b[1]],
    ]
}

fn role_name(r: StmRole) -> &'static str {
    match r {
        StmRole::Strut => "biela",
        StmRole::Tie => "tirante",
    }
}

/// `a` e `b` em lados opostos de `node`, alinhados (tirante que continua).
fn opposite(node: [f64; 2], a: [f64; 2], b: [f64; 2]) -> bool {
    let u = [a[0] - node[0], a[1] - node[1]];
    let v = [b[0] - node[0], b[1] - node[1]];
    let (lu, lv) = (u[0].hypot(u[1]), v[0].hypot(v[1]));
    let cos = (u[0] * v[0] + u[1] * v[1]) / (lu * lv);
    cos < -0.999
}

/// Ângulo (0 a 90°) entre as linhas de duas barras que chegam ao nó.
fn between(nodes: &[[f64; 2]], p: [usize; 2], q: [usize; 2], node: usize) -> f64 {
    let dir = |m: [usize; 2]| {
        let other = if m[0] == node { m[1] } else { m[0] };
        [
            nodes[other][0] - nodes[node][0],
            nodes[other][1] - nodes[node][1],
        ]
    };
    let (u, v) = (dir(p), dir(q));
    let cos = ((u[0] * v[0] + u[1] * v[1]) / (u[0].hypot(u[1]) * v[0].hypot(v[1]))).abs();
    cos.clamp(0.0, 1.0).acos().to_degrees()
}
