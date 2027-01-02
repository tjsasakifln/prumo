//! PRU-046: laje sobre quatro pilares de canto, carga uniforme. Referência
//! independente da casca: o equilíbrio da metade da estrutura cortada no meio
//! do vão, com as reações de base calculadas pelo motor (equilíbrio global)
//! e a carga aplicada. Tolerâncias fixadas antes da comparação.
use super::checks::{check, concrete_input, find, one, put_rule, run_checks};
use super::*;
use prumo_app::SurfaceMeshOptions;
use prumo_mechanics::verification::CheckState;
use std::f64::consts::PI;

const L: f64 = 4.0;
const H: f64 = 3.0;
const Q: f64 = 5_000.0;
/// Erro admitido do momento integrado na malha mais fina contra o equilíbrio.
const STATICS: f64 = 0.03;

pub struct Floor {
    pub surface: Uuid,
    pub rule: Uuid,
    pub concrete: Uuid,
    pub bases: Vec<Uuid>,
    pub material: Uuid,
    pub section: Uuid,
    pub columns: Vec<Uuid>,
}

pub fn floor(host: &ProjectService, opening: bool) -> Floor {
    let (material, section) = setup(host, 0.3, 0.3);
    let corners = [[0.0, 0.0], [L, 0.0], [L, L], [0.0, L]];
    let mut columns = Vec::new();
    let mut bases = Vec::new();
    for (k, p) in corners.iter().enumerate() {
        let id = Uuid::new_v4();
        let project = edit(
            host,
            json!({"edit":"edit_framing","command":{"operation":"put_member","id":id,"input":{
            "name":format!("P{}", k + 1),"kind":"column","path":{"kind":"straight","start":at([p[0],p[1],0.0]),"end":at([p[0],p[1],H])},
            "material_id":material,"sections":[{"fraction":0,"section_id":section}],"variation":"constant","alignment":"centroid",
            "eccentricity":{"values":[0,0,0],"unit":"metre"},"roll_degrees":0,"connections":[null,null]}}}),
        );
        let base = project
            .model
            .analytical_nodes
            .iter()
            .find(|n| n.position_m.as_array() == [p[0], p[1], 0.0])
            .unwrap()
            .id;
        support(host, base, [true; 6]);
        columns.push(id);
        bases.push(base);
    }
    let openings = if opening {
        json!([{"name":"Shaft","outline":[{"x_m":1.5,"y_m":0.5},{"x_m":2.5,"y_m":0.5},{"x_m":2.5,"y_m":1.5},{"x_m":1.5,"y_m":1.5}]}])
    } else {
        json!([])
    };
    let surface = json!({"name":"Laje L1","role":"analytical_source","material_id":material,
        "frame":{"origin_m":[0.0,0.0,H],"u":[1.0,0.0,0.0],"v":[0.0,1.0,0.0]},"kind":{"kind":"solid_slab"},
        "outline":corners.iter().map(|c| json!({"x_m":c[0],"y_m":c[1]})).collect::<Vec<_>>(),
        "openings":openings,"thickness_m":0.2,"regions":[],
        "supports":columns.iter().zip(&corners).map(|(id, c)| json!({"object_id":id,"point":{"x_m":c[0],"y_m":c[1]}})).collect::<Vec<_>>(),
        "edge_conditions":[]});
    let project = edit(
        host,
        json!({"edit":"edit_surfaces","command":{"action":"create","surface":surface}}),
    );
    let surface = project
        .objects
        .iter()
        .find(|o| o.name == "Laje L1")
        .unwrap()
        .id;
    put(
        host,
        "action",
        action(
            "Revestimento",
            "permanent_finish",
            "permanent",
            json!([{"area":{"surface_id":surface,"pressure_pa":Q,"direction":[0.0,0.0,-1.0]}}]),
        ),
    );
    let rule = put_rule(host, "ELU", "ultimate_normal", 1.0, &[], None);
    let concrete = put(host, "concrete", concrete_input(30.0e6));
    Floor {
        surface,
        rule,
        concrete,
        bases,
        material,
        section,
        columns,
    }
}

pub fn mesh(level: u32) -> LinearAnalysisOptions {
    LinearAnalysisOptions {
        surfaces: SurfaceMeshOptions {
            target_size_m: Some(0.5),
            refinement_level: level,
            ..SurfaceMeshOptions::default()
        },
        ..LinearAnalysisOptions::default()
    }
}

pub fn layer(d: f64, bars: Option<(f64, f64)>) -> Value {
    match bars {
        Some((diameter, spacing)) => {
            json!({"effective_depth_m":d,"provided":{"diameter_m":diameter,"spacing_m":spacing}})
        }
        None => json!({"effective_depth_m":d}),
    }
}

pub fn slab(f: &Floor, strips: Value, bars: Option<(f64, f64)>) -> Value {
    json!({"concrete_id":f.concrete,"rule_id":f.rule,"surface_id":f.surface,"reinforcement_angle_deg":0.0,
        "layers":{"positive_z_x":layer(0.17, bars),"positive_z_y":layer(0.16, bars),"negative_z_x":layer(0.17, bars),"negative_z_y":layer(0.16, bars)},
        "strips":strips,"minimum_steel_ratio":c(0.0015),"maximum_spacing_m":c(0.2),"maximum_neutral_axis":c(0.45)})
}

fn detail(r: &CheckResult) -> &SlabDetail {
    match &r.detail {
        Some(CheckDetail::Slab(d)) => d,
        other => panic!("{other:?} {:#?}", r.verifications),
    }
}

/// Momento da metade x < L/2 em torno do eixo do corte (y, em x = L/2,
/// z = H): reações de base dos dois pilares dessa metade e a carga.
fn statics(host: &ProjectService, f: &Floor, level: u32) -> f64 {
    let report = design(
        host,
        DesignRequest::Combinations(CombinationOptions {
            base: mesh(level),
            rule_ids: vec![],
            enumeration: Enumeration::Full,
        }),
    );
    let result = combinations(&report).action_result.clone().unwrap();
    let case = &result.cases[0];
    let project = host.read().unwrap();
    let mut m = 0.0;
    for base in &f.bases {
        let node = project
            .model
            .analytical_nodes
            .iter()
            .find(|n| n.id == *base)
            .unwrap();
        let p = node.position_m.as_array();
        if p[0] > L / 2.0 {
            continue;
        }
        let r = case
            .reactions
            .iter()
            .find(|r| r.node == base.to_string())
            .unwrap();
        // (r − o) × F, componente y: dz·Fx − dx·Fz; mais o momento reativo.
        let (dx, dz) = (p[0] - L / 2.0, p[2] - H);
        m += dz * r.force_n[0] - dx * r.force_n[2] + r.moment_nm[1];
    }
    // Carga q·L·L/2 para baixo no centróide x = L/4.
    let load = -Q * L * L / 2.0;
    m += -(L / 4.0 - L / 2.0) * load;
    m
}

#[test]
fn strip_moment_matches_statics_and_the_mean_varies_less_than_the_peak() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let f = floor(&host, false);
    let strips = json!([{"name":"meio","start_m":[L / 2.0, 0.0],"end_m":[L / 2.0, L],"edge_band_m":0.5},
        {"name":"apoio","start_m":[0.3, 0.0],"end_m":[0.3, L],"edge_band_m":0.5}]);
    let id = check(
        &host,
        "Laje",
        "concrete_slab",
        slab(&f, strips, Some((0.01, 0.1))),
    );
    let mut support = Vec::new();
    for level in 0..3 {
        let r = one(&host, mesh(level), id);
        let d = detail(&r);
        let s = &d.strips[0];
        assert_eq!(s.bars, "x");
        assert_eq!(s.free_ends, ["inicio", "fim"]);
        let below = s.faces.iter().find(|x| x.face == "-z").unwrap();
        // Equilíbrio da metade x < L/2 com as reações do mesmo cálculo.
        let reference = statics(&host, &f, level);
        eprintln!(
            "nível {level}: integral {} equilíbrio {reference}",
            below.normal_integral_nm
        );
        close(below.normal_integral_nm, reference.abs(), STATICS);
        assert!(below.required.area_m2_per_m > 0.0);
        assert_eq!(find(&r, "flexão x face -z").state, CheckState::Satisfies);
        assert_eq!(s.edge_bands.len(), 4);
        let near = d.strips[1].faces.iter().find(|x| x.face == "+z").unwrap();
        support.push((near.mean_nm_per_m, near.peak_nm_per_m));
    }
    eprintln!("junto ao apoio (média, pico): {support:?}");
    let change = |a: f64, b: f64| ((b - a) / a).abs();
    let (mean, peak) = (
        change(support[1].0, support[2].0),
        change(support[1].1, support[2].1),
    );
    assert!(mean < peak, "média {mean} pico {peak}");
}

#[test]
fn opening_free_edge_and_cut_position_are_checked_apart() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let f = floor(&host, true);
    // Corte pela abertura sem reforço declarado e sem faixa de borda.
    let strips = json!([{"name":"abertura","start_m":[2.0, 0.0],"end_m":[2.0, L]}]);
    let id = check(
        &host,
        "Laje",
        "concrete_slab",
        slab(&f, strips, Some((0.01, 0.1))),
    );
    let r = one(&host, mesh(1), id);
    let s = &detail(&r).strips[0];
    close(s.interrupted_m, 1.0, 1e-6);
    assert_eq!(
        find(&r, "reforço de abertura").state,
        CheckState::IncompleteData
    );
    assert_eq!(find(&r, "faixa de borda").state, CheckState::IncompleteData);
    assert!(r.state >= CheckState::IncompleteData);
    // Reforço declarado: metade das barras interrompidas de cada lado.
    let need = std::f64::consts::PI * 0.01 * 0.01 / 4.0 / 0.1 * 1.0 / 2.0;
    let strips = json!([{"name":"abertura","start_m":[2.0, 0.0],"end_m":[2.0, L],"edge_band_m":0.4,"opening_trimmer_m2":need * 0.99}]);
    let id = check(
        &host,
        "Laje 2",
        "concrete_slab",
        slab(&f, strips, Some((0.01, 0.1))),
    );
    let r = one(&host, mesh(1), id);
    let v = find(&r, "reforço de abertura");
    assert_eq!(v.state, CheckState::DoesNotSatisfy);
    close(v.limit.unwrap(), need, 1e-9);
    // Corte oblíquo à armadura e corte fora da linha de nós.
    let strips = json!([{"name":"oblíquo","start_m":[0.0, 0.0],"end_m":[L, L]}]);
    let id = check(&host, "Laje 3", "concrete_slab", slab(&f, strips, None));
    let r = one(&host, mesh(1), id);
    assert_eq!(r.state, CheckState::IncompleteData);
    assert!(
        r.verifications[0]
            .note
            .as_ref()
            .unwrap()
            .contains("perpendicular")
    );
    // Sem barras escolhidas, nada é aprovado.
    let strips = json!([{"name":"meio","start_m":[3.0, 0.0],"end_m":[3.0, L],"edge_band_m":0.5}]);
    let id = check(&host, "Laje 4", "concrete_slab", slab(&f, strips, None));
    let r = one(&host, mesh(1), id);
    assert_eq!(
        find(&r, "armadura x face -z").state,
        CheckState::IncompleteData
    );
}

/// Momento em torno de um eixo horizontal de direção `t` pelo ponto
/// `o` (z = H) das forças do lado `side` (produto vetorial com t < 0 ou > 0):
/// reações de base do mesmo cálculo e a carga da parte do contorno.
fn statics_about(host: &ProjectService, f: &Floor, level: u32, o: [f64; 2], t: [f64; 2]) -> f64 {
    let report = design(
        host,
        DesignRequest::Combinations(CombinationOptions {
            base: mesh(level),
            rule_ids: vec![],
            enumeration: Enumeration::Full,
        }),
    );
    let result = combinations(&report).action_result.clone().unwrap();
    let case = &result.cases[0];
    let project = host.read().unwrap();
    let side = |p: [f64; 2]| (p[0] - o[0]) * t[1] - (p[1] - o[1]) * t[0];
    let axis = [t[0], t[1], 0.0];
    let moment = |r: [f64; 3], force: [f64; 3], couple: [f64; 3]| {
        let d = [r[0] - o[0], r[1] - o[1], r[2] - H];
        let m = [
            d[1] * force[2] - d[2] * force[1] + couple[0],
            d[2] * force[0] - d[0] * force[2] + couple[1],
            d[0] * force[1] - d[1] * force[0] + couple[2],
        ];
        m[0] * axis[0] + m[1] * axis[1] + m[2] * axis[2]
    };
    let mut total = 0.0;
    for base in &f.bases {
        let p = project
            .model
            .analytical_nodes
            .iter()
            .find(|n| n.id == *base)
            .unwrap()
            .position_m
            .as_array();
        if side([p[0], p[1]]) >= 0.0 {
            continue;
        }
        let r = case
            .reactions
            .iter()
            .find(|r| r.node == base.to_string())
            .unwrap();
        total += moment(p, r.force_n, r.moment_nm);
    }
    // Parte do quadrado com side < 0, recortada pela reta (Sutherland–Hodgman).
    let square = [[0.0, 0.0], [L, 0.0], [L, L], [0.0, L]];
    let mut part: Vec<[f64; 2]> = Vec::new();
    for i in 0..4 {
        let (a, b) = (square[i], square[(i + 1) % 4]);
        let (sa, sb) = (side(a), side(b));
        if sa < 0.0 {
            part.push(a);
        }
        if (sa < 0.0) != (sb < 0.0) {
            let k = sa / (sa - sb);
            part.push([a[0] + k * (b[0] - a[0]), a[1] + k * (b[1] - a[1])]);
        }
    }
    let (mut area, mut cx, mut cy) = (0.0, 0.0, 0.0);
    for i in 0..part.len() {
        let (a, b) = (part[i], part[(i + 1) % part.len()]);
        let w = a[0] * b[1] - b[0] * a[1];
        area += w / 2.0;
        cx += (a[0] + b[0]) * w / 6.0;
        cy += (a[1] + b[1]) * w / 6.0;
    }
    total += moment([cx / area, cy / area, H], [0.0, 0.0, -Q * area], [0.0; 3]);
    total
}

#[test]
fn oblique_reinforcement_rotates_the_moments_as_a_tensor() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let f = floor(&host, false);
    // Armadura x a 30°: o corte perpendicular a ela tem a direção de y da
    // armadura (120°) e passa pelo centro da laje.
    let angle = 30.0_f64.to_radians();
    let t = [-angle.sin(), angle.cos()];
    let o = [L / 2.0, L / 2.0];
    let s0 = -(o[1] / t[1]);
    let s1 = (L - o[1]) / t[1];
    let start = [o[0] + s0 * t[0], o[1] + s0 * t[1]];
    let end = [o[0] + s1 * t[0], o[1] + s1 * t[1]];
    let strips = json!([{"name":"oblíquo","start_m":start,"end_m":end,"edge_band_m":0.5}]);
    let mut value = slab(&f, strips, Some((0.01, 0.1)));
    value["reinforcement_angle_deg"] = json!(30.0);
    let id = check(&host, "Laje", "concrete_slab", value);
    let r = one(&host, mesh(1), id);
    let s = &detail(&r).strips[0];
    assert_eq!(s.bars, "x");
    let below = s.faces.iter().find(|x| x.face == "-z").unwrap();
    let reference = statics_about(&host, &f, 1, o, t);
    eprintln!(
        "oblíquo: integral {} equilíbrio {reference}",
        below.normal_integral_nm
    );
    close(below.normal_integral_nm, reference.abs(), STATICS);
}

// PRU-047: punção.

pub fn punching(
    f: &Floor,
    column: Uuid,
    end: &str,
    reach: f64,
    strut: f64,
    reinforcement: Option<Value>,
    perimeters: Value,
) -> Value {
    let mut v = json!({"concrete_id":f.concrete,"rule_id":f.rule,"surface_id":f.surface,"member_id":column,"member_end":end,
        "column_size_m":[0.3, 0.3],"face_effective_depth_m":0.17,"perimeters":perimeters,
        "opening_reach_m":c(reach),"moment_factor":[c(0.6), c(0.6)],
        "concrete":{"coefficient":c(0.13),"size_depth_m":c(0.2),"size_maximum":c(2.0),"ratio_maximum":c(0.02)},
        "strut_factor":c(strut)});
    if let Some(r) = reinforcement {
        v["reinforcement"] = r;
    }
    v
}

fn punching_detail(r: &CheckResult) -> &PunchingDetail {
    match &r.detail {
        Some(CheckDetail::Punching(d)) => d,
        other => panic!("{other:?} {:#?}", r.verifications),
    }
}

/// Reações de base do pilar do nó `base` no cálculo por ação (fator 1).
fn base_reaction(host: &ProjectService, base: Uuid) -> ([f64; 3], [f64; 3]) {
    let report = design(
        host,
        DesignRequest::Combinations(CombinationOptions {
            base: mesh(1),
            rule_ids: vec![],
            enumeration: Enumeration::Full,
        }),
    );
    let result = combinations(&report).action_result.clone().unwrap();
    let r = result.cases[0]
        .reactions
        .iter()
        .find(|r| r.node == base.to_string())
        .unwrap()
        .clone();
    (r.force_n, r.moment_nm)
}

#[test]
fn corner_column_uses_its_own_perimeter_and_the_column_forces() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let f = floor(&host, false);
    let project = host.read().unwrap();
    // Pilar do canto (0, 0): o primeiro criado.
    let column = project
        .model
        .analytical_members
        .iter()
        .find(|m| m.start_node_id == f.bases[0])
        .unwrap()
        .id;
    drop(project);
    let a = 2.0 * 0.17;
    let perimeters = json!([{"name":"u1","loaded_size_m":[0.3, 0.3],"distance_m":a,"effective_depth_m":0.17,"steel_ratio":0.008}]);
    let id = check(
        &host,
        "Punção canto",
        "punching",
        punching(&f, column, "end", 1.0, 0.3, None, perimeters),
    );
    let r = one(&host, mesh(1), id);
    let d = punching_detail(&r);
    close(d.column_centre_m[0] + 1.0, 1.0, 1e-9);
    // Perímetro de canto à mão: metade de cada lado dentro da laje e um
    // quarto de círculo: 0,15 + 0,15 + π·a/2.
    let hand = 0.15 + 0.15 + std::f64::consts::PI * a / 2.0;
    let u1 = &d.perimeters[0];
    close(u1.geometry.length_m, hand, 2e-3);
    assert!(u1.geometry.edge_cut_m > u1.geometry.length_m);
    // Força: igual à reação vertical da base (pilar sem carga própria) e,
    // pela simetria, perto de um quarto da carga (a malha não é simétrica).
    let (force, moment) = base_reaction(&host, f.bases[0]);
    close(d.demands[0].shear_n, force[2].abs(), 1e-6);
    close(force[2], Q * L * L / 4.0, 1e-3);
    // Momento no topo pelo equilíbrio do pilar livre (reações da base F e
    // M_b aplicadas a ele): M_t + M_b + (p_base − p_topo) × F = 0, com
    // p_base − p_topo = (0, 0, −H).
    let top = [-(moment[0] + H * force[1]), -(moment[1] - H * force[0])];
    eprintln!("base {force:?} {moment:?} topo {top:?}");
    assert!(top[0].abs() > 100.0, "momento nulo: {top:?}");
    close(d.demands[0].moments_nm[0], top[0].abs(), 1e-6);
    close(d.demands[0].moments_nm[1], top[1].abs(), 1e-6);
    // Tensão refeita com a fórmula declarada, no centróide do perímetro.
    let g = &u1.geometry;
    let e = [
        g.centroid_m[0] - d.column_centre_m[0],
        g.centroid_m[1] - d.column_centre_m[1],
    ];
    let v = d.demands[0].shear_n;
    let m = [top[0].abs() + v * e[1].abs(), top[1].abs() + v * e[0].abs()];
    let tau = v / (g.length_m * 0.17)
        * (1.0
            + 0.6 * m[0] / v * g.length_m / g.modulus_m2[0]
            + 0.6 * m[1] / v * g.length_m / g.modulus_m2[1]);
    close(u1.stress_pa, tau, 1e-9);
    let rd = 0.13 * 2.0 * (100.0_f64 * 0.008 * 30.0).cbrt() * 1.0e6;
    close(u1.resistance_pa, rd, 1e-9);
}

#[test]
fn opening_reinforcement_and_transfer_column() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let f = floor(&host, true);
    let project = host.read().unwrap();
    let column = project
        .model
        .analytical_members
        .iter()
        .find(|m| m.start_node_id == f.bases[0])
        .unwrap()
        .id;
    drop(project);
    let perimeters = |reinforced: bool| {
        let mut list = vec![
            json!({"name":"u1","loaded_size_m":[0.3, 0.3],"distance_m":0.34,"effective_depth_m":0.17,"steel_ratio":0.008,"reinforced":reinforced}),
        ];
        if reinforced {
            list.push(json!({"name":"externo","loaded_size_m":[0.3, 0.3],"distance_m":1.0,"effective_depth_m":0.17,"steel_ratio":0.008}));
        }
        json!(list)
    };
    // Alcance curto: a abertura (a 1,58 m do canto) não influi; alcance
    // longo: o perímetro perde a sombra dela e a tensão sobe.
    let near = check(
        &host,
        "perto",
        "punching",
        punching(&f, column, "end", 1.0, 0.3, None, perimeters(false)),
    );
    let far = check(
        &host,
        "longe",
        "punching",
        punching(&f, column, "end", 3.0, 0.3, None, perimeters(false)),
    );
    let results = run_checks(&host, mesh(1), &[near, far]);
    let (a, b) = (punching_detail(&results[0]), punching_detail(&results[1]));
    assert_eq!(a.perimeters[0].geometry.opening_cut_m, 0.0);
    assert!(b.perimeters[0].geometry.opening_cut_m > 0.0);
    close(
        b.perimeters[0].geometry.length_m + b.perimeters[0].geometry.opening_cut_m,
        a.perimeters[0].geometry.length_m,
        1e-9,
    );
    assert!(b.perimeters[0].stress_pa > a.perimeters[0].stress_pa);
    // Armadura abundante não esconde a biela: fator de biela pequeno reprova
    // o contorno do pilar mesmo com o perímetro armado aprovado.
    let studs = json!({"area_per_row_m2":5.0e-3,"radial_spacing_m":0.08,"angle_deg":90.0,"concrete_factor":c(0.75),"steel_factor":c(1.5),"maximum_stress_pa":c(300.0e6)});
    let id = check(
        &host,
        "armada",
        "punching",
        punching(
            &f,
            column,
            "end",
            1.0,
            0.01,
            Some(studs.clone()),
            perimeters(true),
        ),
    );
    let r = one(&host, mesh(1), id);
    assert_eq!(
        find(&r, "punção u1 com armadura").state,
        CheckState::Satisfies
    );
    assert_eq!(
        find(&r, "biela no contorno do pilar").state,
        CheckState::DoesNotSatisfy
    );
    assert_eq!(r.state, CheckState::DoesNotSatisfy);
    // Armadura sem perímetro externo declarado: nada aprovado.
    let id = check(
        &host,
        "sem externo",
        "punching",
        punching(
            &f,
            column,
            "end",
            1.0,
            0.3,
            Some(studs),
            json!([{"name":"u1","loaded_size_m":[0.3, 0.3],"distance_m":0.34,"effective_depth_m":0.17,"steel_ratio":0.008,"reinforced":true}]),
        ),
    );
    let r = one(&host, mesh(1), id);
    assert_eq!(r.state, CheckState::IncompleteData);
    assert!(
        r.verifications[0]
            .note
            .as_deref()
            .unwrap_or("")
            .contains("mais afastado"),
        "{:?}",
        r.verifications
    );
    // Perímetro sem armadura mais perto que o armado não conta como externo.
    let studs2 = json!({"area_per_row_m2":5.0e-3,"radial_spacing_m":0.08,"angle_deg":90.0,"concrete_factor":c(0.75),"steel_factor":c(1.5),"maximum_stress_pa":c(300.0e6)});
    let inner = json!([{"name":"u1","loaded_size_m":[0.3, 0.3],"distance_m":0.34,"effective_depth_m":0.17,"steel_ratio":0.008,"reinforced":true},
        {"name":"perto","loaded_size_m":[0.3, 0.3],"distance_m":0.05,"effective_depth_m":0.17,"steel_ratio":0.008}]);
    let id = check(
        &host,
        "externo perto",
        "punching",
        punching(&f, column, "end", 1.0, 0.3, Some(studs2), inner),
    );
    assert_eq!(one(&host, mesh(1), id).state, CheckState::IncompleteData);
    // Altura útil maior que a espessura (0,20 m): recusada.
    let deep = json!([{"name":"u1","loaded_size_m":[0.3, 0.3],"distance_m":0.34,"effective_depth_m":0.35,"steel_ratio":0.008}]);
    let id = check(
        &host,
        "d grande",
        "punching",
        punching(&f, column, "end", 1.0, 0.3, None, deep),
    );
    assert_eq!(one(&host, mesh(1), id).state, CheckState::IncompleteData);
    // Extremidade errada: a base do pilar não está no plano da laje.
    let id = check(
        &host,
        "base",
        "punching",
        punching(&f, column, "start", 1.0, 0.3, None, perimeters(false)),
    );
    let r = one(&host, mesh(1), id);
    assert_eq!(r.state, CheckState::IncompleteData);
}

// PRU-048: fissuração e tensões em serviço.

fn width_model() -> Value {
    json!({"c1":c(12.5),"c2":c(3.0),"c3":c(4.0),"c4":c(45.0),"bond":c(2.25),"region_diameters":c(7.5)})
}

fn cracking(concrete: Uuid, rule: Uuid, sustained: Uuid, target: Value, limit: f64) -> Value {
    json!({"concrete_id":concrete,"rule_id":rule,"sustained_rule_id":sustained,"target":target,
        "creep_coefficient":c(2.0),"shrinkage_strain":c(3.0e-4),"width":width_model(),"width_limit_m":c(limit),
        "concrete_stress_factor":c(0.6),"steel_stress_factor":c(0.8)})
}

fn cracking_detail(r: &CheckResult) -> &CrackingDetail {
    match &r.detail {
        Some(CheckDetail::Cracking(d)) => d,
        other => panic!("{other:?} {:#?}", r.verifications),
    }
}

/// Seção fissurada retangular à mão com armadura comprimida As' a d':
/// b·x²/2 + (n − 1)·As'·(x − d') = n·As·(d − x).
fn hand_double(b: f64, d: f64, area: f64, top: f64, dc: f64, n: f64, m: f64) -> (f64, f64) {
    let (p, q) = (
        n * area + (n - 1.0) * top,
        n * area * d + (n - 1.0) * top * dc,
    );
    let x = (-p + (p * p + 2.0 * b * q).sqrt()) / b;
    let i = b * x.powi(3) / 3.0 + (n - 1.0) * top * (x - dc).powi(2) + n * area * (d - x).powi(2);
    (m * x / i, n * m * (d - x) / i)
}

fn hand_cracked(b: f64, d: f64, area: f64, n: f64, m: f64) -> (f64, f64) {
    hand_double(b, d, area, 0.0, 0.0, n, m)
}

#[test]
fn beam_passes_the_ultimate_state_and_fails_in_cracking() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let b = beam(&host, false);
    let on = |q: f64| json!([line(b.members[0], q), line(b.members[1], q)]);
    put(
        &host,
        "action",
        action("Permanente", "permanent_finish", "permanent", on(-8.0e3)),
    );
    put(
        &host,
        "action",
        action("Uso", "occupancy", "variable", on(-4.0e3)),
    );
    let ultimate = put_rule(
        &host,
        "última",
        "ultimate_normal",
        1.4,
        &[("occupancy", 1.4, 0.5)],
        None,
    );
    let frequent = put_rule(
        &host,
        "frequente",
        "service_frequent",
        1.0,
        &[("occupancy", 0.6, 0.4)],
        None,
    );
    let sustained = put_rule(
        &host,
        "quase permanente",
        "service_quasi_permanent",
        1.0,
        &[("occupancy", 0.4, 0.4)],
        None,
    );
    let concrete = put(&host, "concrete", concrete_input(30.0e6));
    let rebar = |y: f64, z: f64, d: f64| json!({"y_m":y,"z_m":z,"diameter_m":d});
    let section = |d: f64| json!({"outline_m":[[0.0, 0.0], [0.2, 0.0], [0.2, 0.5], [0.0, 0.5]],"bars":[rebar(0.05, 0.05, d), rebar(0.15, 0.05, d), rebar(0.05, 0.45, 0.01), rebar(0.15, 0.45, 0.01)]});
    let target = |d: f64| json!({"kind":"members","member_ids":b.members,"section":section(d)});
    // Dimensionamento no ELU com 2 φ 25 embaixo: aprovado.
    let uls = check(
        &host,
        "Viga ELU",
        "concrete_beam",
        super::checks::beam_check_value(concrete, ultimate, b.members, 0.025, 0.01),
    );
    let tight = check(
        &host,
        "Viga ELS",
        "cracking",
        cracking(concrete, frequent, sustained, target(0.025), 0.15e-3),
    );
    let wide = check(
        &host,
        "Viga ELS φ 32",
        "cracking",
        cracking(concrete, frequent, sustained, target(0.032), 0.15e-3),
    );
    let results = run_checks(&host, slender(), &[uls, tight, wide]);
    assert_eq!(
        results[0].state,
        CheckState::Satisfies,
        "{:#?}",
        results[0].verifications
    );
    assert_eq!(
        find(&results[1], "abertura de fissura").state,
        CheckState::DoesNotSatisfy
    );
    assert_eq!(results[1].state, CheckState::DoesNotSatisfy);
    // Referência: meio do vão, M = q·L²/8, seção fissurada com as duas
    // armaduras.
    let d = cracking_detail(&results[1]);
    let q = 8.0e3 + 0.6 * 4.0e3;
    let m = q * SPAN * SPAN / 8.0;
    let mid = d
        .short_term
        .iter()
        .max_by(|a, b| a.moment_nm.total_cmp(&b.moment_nm))
        .unwrap();
    close(mid.moment_nm, m, 1e-6);
    let n = 200.0e9 / E;
    let area = 2.0 * PI * 0.0125 * 0.0125;
    let (sc, ss) = hand_double(0.2, 0.45, area, 2.0 * PI * 0.005 * 0.005, 0.05, n, m);
    close(mid.steel_pa, ss, 2e-3);
    close(mid.concrete_pa, sc, 2e-3);
    // Abertura à mão com a tensão do motor (as duas formas).
    let w = mid.width.unwrap();
    let base = 0.025 / (12.5 * 2.25) * mid.steel_pa / 200.0e9;
    let rho = PI * 0.0125 * 0.0125 / w.region_m2;
    close(
        w.width_m,
        (base * 3.0 * mid.steel_pa / 3.0e6).min(base * (4.0 / rho + 45.0)),
        1e-9,
    );
    // Bitola maior: tensão e abertura menores.
    let e = cracking_detail(&results[2]);
    let mid2 = e
        .short_term
        .iter()
        .max_by(|a, b| a.moment_nm.total_cmp(&b.moment_nm))
        .unwrap();
    assert!(mid2.steel_pa < mid.steel_pa);
    assert!(mid2.width.unwrap().width_m < w.width_m);
    // Longo prazo separado: a tensão no concreto cai e a do aço sobe.
    assert!(
        d.long_term_increment_pa[0] < 0.0 && d.long_term_increment_pa[1] > 0.0,
        "{:?}",
        d.long_term_increment_pa
    );
}

#[test]
fn slab_under_sustained_load_and_service_rules_are_required() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let f = floor(&host, false);
    let sustained = put_rule(
        &host,
        "quase permanente",
        "service_quasi_permanent",
        1.0,
        &[],
        None,
    );
    let layer = json!({"effective_depth_m":0.17,"provided":{"diameter_m":0.01,"spacing_m":0.15}});
    let strip = json!({"name":"meio","start_m":[L / 2.0, 0.0],"end_m":[L / 2.0, L]});
    let target = json!({"kind":"slab_strip","surface_id":f.surface,"reinforcement_angle_deg":0.0,"strip":strip,"positive_z":layer,"negative_z":layer});
    let id = check(
        &host,
        "Laje ELS",
        "cracking",
        cracking(f.concrete, sustained, sustained, target.clone(), 0.3e-3),
    );
    let slab_id = check(
        &host,
        "Laje ELU",
        "concrete_slab",
        slab(
            &f,
            json!([{"name":"meio","start_m":[L / 2.0, 0.0],"end_m":[L / 2.0, L],"edge_band_m":0.5}]),
            Some((0.01, 0.15)),
        ),
    );
    let results = run_checks(&host, mesh(1), &[id, slab_id]);
    let d = cracking_detail(&results[0]);
    let s = detail(&results[1]);
    // O momento médio de serviço é o da verificação de laje (regra com
    // fator 1 nas duas), vezes o espaçamento.
    let below = s.strips[0].faces.iter().find(|x| x.face == "-z").unwrap();
    let service = d
        .short_term
        .iter()
        .find(|p| p.place.ends_with("face -z"))
        .unwrap();
    close(service.moment_nm, below.mean_nm_per_m * 0.15, 1e-9);
    let (sc, ss) = hand_cracked(
        0.15,
        0.17,
        PI * 0.005 * 0.005,
        200.0e9 / E,
        service.moment_nm,
    );
    close(service.steel_pa, ss, 2e-3);
    close(service.concrete_pa, sc, 2e-3);
    // Regra de estado limite último no lugar da de serviço: fora do domínio.
    let wrong = check(
        &host,
        "Laje regra errada",
        "cracking",
        cracking(f.concrete, f.rule, sustained, target, 0.3e-3),
    );
    let r = one(&host, mesh(1), wrong);
    assert_eq!(r.state, CheckState::OutOfDomain);
}

#[test]
fn tie_in_tension_takes_the_whole_force_in_the_bars() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let ids = setup(&host, 0.3, 0.3);
    let (tie, a, b) = member(&host, "beam", ids, at([0.0; 3]), at([3.0, 0.0, 0.0]));
    support(&host, a, [true; 6]);
    support(&host, b, [false, true, true, true, false, false]);
    let force = 200.0e3;
    put(
        &host,
        "action",
        action(
            "Tração",
            "permanent_finish",
            "permanent",
            json!([{"member_point":{"member_id":tie,"distance_m":3.0,"force_n":[force, 0.0, 0.0]}}]),
        ),
    );
    let rule = put_rule(
        &host,
        "quase permanente",
        "service_quasi_permanent",
        1.0,
        &[],
        None,
    );
    let concrete = put(&host, "concrete", concrete_input(30.0e6));
    let rebar = |y: f64, z: f64| json!({"y_m":y,"z_m":z,"diameter_m":0.016});
    let section = json!({"outline_m":[[0.0, 0.0], [0.3, 0.0], [0.3, 0.3], [0.0, 0.3]],"bars":[rebar(0.05, 0.05), rebar(0.25, 0.05), rebar(0.05, 0.25), rebar(0.25, 0.25)]});
    let id = check(
        &host,
        "Tirante",
        "cracking",
        cracking(
            concrete,
            rule,
            rule,
            json!({"kind":"members","member_ids":[tie],"section":section}),
            0.3e-3,
        ),
    );
    let r = one(&host, slender(), id);
    let d = cracking_detail(&r);
    let area = 4.0 * PI * 0.008 * 0.008;
    // A estação sobre a carga (x = 3 m) fica com o esforço depois dela.
    let inner: Vec<_> = d
        .short_term
        .iter()
        .filter(|p| !p.place.ends_with("x = 3.000 m"))
        .collect();
    assert!(inner.len() >= 2);
    for p in inner {
        close(p.axial_n, -force, 1e-6);
        close(p.steel_pa, force / area, 1e-6);
        assert_eq!(p.concrete_pa, 0.0);
    }
    // Abertura à mão, barra de canto: quadrado de meio lado 7,5·φ = 0,12 m
    // em torno de (0,05; 0,05) cortado pela seção: 0,17 x 0,17.
    let w = d.short_term[0].width.unwrap();
    close(w.region_m2, 0.17 * 0.17, 1e-9);
    let sigma = force / area;
    let base = 0.016 / (12.5 * 2.25) * sigma / 200.0e9;
    let rho = PI * 0.008 * 0.008 / (0.17 * 0.17);
    close(
        w.width_m,
        (base * 3.0 * sigma / 3.0e6).min(base * (4.0 / rho + 45.0)),
        1e-9,
    );
    // No tirante, fluência e retração (concreto sem tensão) não mudam a
    // tensão da armadura.
    assert!(
        d.long_term_increment_pa[1].abs() < 1.0,
        "{:?}",
        d.long_term_increment_pa
    );
    // Coeficiente nulo na abertura: recusado ao gravar.
    let mut zero = cracking(
        concrete,
        rule,
        rule,
        json!({"kind":"members","member_ids":[tie],"section":section}),
        0.3e-3,
    );
    zero["width"]["c2"] = c(0.0);
    assert!(basis(&host, json!({"operation":"put_check","id":Uuid::new_v4(),"check":{"name":"zero","kind":{"cracking":zero}}})).is_err());
    // Carga lateral: momento no outro plano, flexão oblíqua fora do domínio.
    put(
        &host,
        "action",
        action(
            "Lateral",
            "permanent_finish",
            "permanent",
            json!([{"member_line":{"member_id":tie,"start_m":0.0,"end_m":3.0,"start_n_per_m":[0.0, 2.0e3, 0.0],"end_n_per_m":[0.0, 2.0e3, 0.0]}}]),
        ),
    );
    assert_eq!(one(&host, slender(), id).state, CheckState::OutOfDomain);
}

/// Pilar que nasce na laje (laje de transferência) e pilar contínuo.
#[test]
fn transfer_column_and_continuous_column() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let f = floor(&host, false);
    let (material, section) = (f.material, f.section);
    // Pilar sobre o ponto (2, 2) da laje, carga de 100 kN no topo; a laje
    // recebe a força pelo nó da malha no centro.
    let add = |host: &ProjectService, name: &str, x: f64, y: f64| {
        let id = Uuid::new_v4();
        // Nó existente no ponto, quando houver (pilar contínuo).
        let existing = host
            .read()
            .unwrap()
            .model
            .analytical_nodes
            .iter()
            .find(|n| n.position_m.as_array() == [x, y, H])
            .map(|n| n.id);
        let start = existing.map_or_else(|| at([x, y, H]), |n| json!({"point":"node","node_id":n}));
        let connections = json!([existing.map(|n| json!(n)), null]);
        edit(
            host,
            json!({"edit":"edit_framing","command":{"operation":"put_member","id":id,"input":{
            "name":name,"kind":"column","path":{"kind":"straight","start":start,"end":at([x, y, 2.0 * H])},
            "material_id":material,"sections":[{"fraction":0,"section_id":section}],"variation":"constant","alignment":"centroid",
            "eccentricity":{"values":[0,0,0],"unit":"metre"},"roll_degrees":0,"connections":connections}}}),
        );
        (
            id,
            host.read()
                .unwrap()
                .model
                .analytical_members
                .last()
                .unwrap()
                .id,
        )
    };
    let (framing, upper) = add(&host, "P5", 2.0, 2.0);
    let corners = [[0.0, 0.0], [L, 0.0], [L, L], [0.0, L]];
    let mut supports: Vec<Value> = f
        .columns
        .iter()
        .zip(&corners)
        .map(|(id, c)| json!({"object_id":id,"point":{"x_m":c[0],"y_m":c[1]}}))
        .collect();
    supports.push(json!({"object_id":framing,"point":{"x_m":2.0,"y_m":2.0}}));
    edit(
        &host,
        json!({"edit":"edit_surfaces","command":{"action":"set_supports","object_id":f.surface,"supports":supports}}),
    );
    let top = host
        .read()
        .unwrap()
        .model
        .analytical_nodes
        .iter()
        .find(|n| n.position_m.as_array() == [2.0, 2.0, 2.0 * H])
        .unwrap()
        .id;
    support(&host, top, [true, true, false, false, false, false]);
    let load = 100.0e3;
    put(
        &host,
        "action",
        action(
            "Pilar",
            "permanent_finish",
            "permanent",
            json!([{"member_point":{"member_id":upper,"distance_m":H,"force_n":[0.0, 0.0, -load]}}]),
        ),
    );
    let perimeters = json!([{"name":"u1","loaded_size_m":[0.3, 0.3],"distance_m":0.34,"effective_depth_m":0.17,"steel_ratio":0.008}]);
    let id = check(
        &host,
        "Transferência",
        "punching",
        punching(&f, upper, "start", 1.0, 0.3, None, perimeters.clone()),
    );
    let r = one(&host, mesh(1), id);
    let d = punching_detail(&r);
    // Pilar interno: perímetro inteiro, à mão.
    close(
        d.perimeters[0].geometry.length_m,
        4.0 * 0.3 + 2.0 * std::f64::consts::PI * 0.34,
        2e-3,
    );
    close(d.column_centre_m[0], 2.0, 1e-9);
    // Força: a carga do topo (pilar sem peso próprio nas ações).
    close(d.demands[0].shear_n, load, 1e-6);
    // Lance superior sobre um pilar de canto: duas barras no nó, fora do
    // domínio.
    let (_, over) = add(&host, "P1 superior", 0.0, 0.0);
    let id = check(
        &host,
        "Contínuo",
        "punching",
        punching(&f, over, "start", 1.0, 0.3, None, perimeters),
    );
    assert_eq!(one(&host, mesh(1), id).state, CheckState::OutOfDomain);
}
