//! PRU-052: detalhamento de pilares, nós e transições. Referências à mão,
//! sem o motor:
//! - pilar em balanço de 6 m engastado na base, 0,4 x 0,4 m até 3 m e
//!   0,3 x 0,3 m (centrado) até o topo, com P = 500 kN e H = 20 kN no topo:
//!   N = −P e M(x) = H·(6 − x);
//! - lb = φ/4·fyd/fbd e transpasse 1,5·lb; o gancho (0,7·lb com extensão
//!   de pelo menos 5φ) só vale para as barras das vigas que terminam no nó;
//! - momento resistente com força normal por equilíbrio da seção com
//!   parábola-retângulo e duas camadas simétricas (`hand_column_moment`).
use super::checks::{check, concrete_input, find, one, put_rule};
use super::*;
use prumo_mechanics::verification::{CheckState, Verification};
use std::f64::consts::PI;

const H: f64 = 20.0e3;
const P: f64 = 500.0e3;
const FYD: f64 = 400.0e6;
const BOND: f64 = 2.5e6;
const HOOK: f64 = 0.7;

struct Column {
    host: ProjectService,
    segments: [Uuid; 2],
    nodes: [Uuid; 2],
    rule: Uuid,
    concrete: Uuid,
}

fn column(directory: &tempfile::TempDir) -> Column {
    let host = service(directory);
    let lower = setup(&host, 0.4, 0.4);
    let upper = setup(&host, 0.3, 0.3);
    let (a, base, middle) = member(&host, "column", lower, at([0.0; 3]), at([0.0, 0.0, 3.0]));
    let (b, _, top) = member(
        &host,
        "column",
        upper,
        json!({"point":"node","node_id":middle}),
        at([0.0, 0.0, 6.0]),
    );
    support(&host, base, [true; 6]);
    put(
        &host,
        "action",
        action(
            "Topo",
            "permanent_finish",
            "permanent",
            json!([{"member_point":{"member_id":b,"distance_m":3.0,"force_n":[H, 0.0, -P]}}]),
        ),
    );
    Column {
        rule: put_rule(&host, "ELU", "ultimate_normal", 1.0, &[], None),
        concrete: put(&host, "concrete", concrete_input(30.0e6)),
        host,
        segments: [a, b],
        nodes: [middle, top],
    }
}

fn bar(line: &str, diameter: f64, start: f64, end: f64, hooks: [f64; 2]) -> Value {
    json!({"line":line,"diameter_m":diameter,"start_m":start,"end_m":end,"hooks_m":hooks})
}

const LOWER: [&str; 4] = ["L1", "L2", "L3", "L4"];
const UPPER: [&str; 4] = ["U1", "U2", "U3", "U4"];

/// Arranques φ20 de −0,85 a 1,3 m emendados às barras φ20 de 0 a 3,03 m
/// (dentro do nó); barras φ16 do trecho de cima desde 2,3 m (dentro do
/// pilar de baixo) até 5,97 m, dentro do nó de cobertura.
fn base_bars() -> Vec<Value> {
    let mut out = Vec::new();
    for l in LOWER {
        out.push(bar(l, 0.02, -0.85, 1.3, [0.0, 0.0]));
        out.push(bar(l, 0.02, 0.0, 3.03, [0.0, 0.15]));
    }
    for l in UPPER {
        out.push(bar(l, 0.016, 2.3, 5.97, [0.0, 0.15]));
    }
    out
}

fn square(a: f64, b: f64) -> Value {
    json!([[a, a], [b, a], [b, b], [a, b]])
}

fn lines(lower: f64) -> Value {
    let (a, b) = (lower, 0.4 - lower);
    json!([{"name":"L1","position_m":[a, a]},{"name":"L2","position_m":[b, a]},{"name":"L3","position_m":[b, b]},{"name":"L4","position_m":[a, b]},
        {"name":"U1","position_m":[0.1, 0.1]},{"name":"U2","position_m":[0.3, 0.1]},{"name":"U3","position_m":[0.3, 0.3]},{"name":"U4","position_m":[0.1, 0.3]},
        {"name":"M","position_m":[0.2, 0.05]}])
}

fn joint_bar(name: &str, axis: &str, lateral: f64, elevation: f64, diameter: f64) -> Value {
    json!({"name":name,"axis":axis,"lateral_m":lateral,"elevation_m":elevation,"diameter_m":diameter})
}

/// Nó intermediário (0,85 m abaixo e 0,05 m acima do nó): viga em y com
/// fundo φ16 a 0,15 e 0,25 m, viga em z 5 cm acima. Nó de cobertura (0,7 m
/// abaixo): viga em y termina no nó com gancho.
fn joints(m: &Column, crossing: f64, ending: f64) -> Value {
    let mut end = joint_bar("V3", "y", 0.2, -0.4, ending);
    end["ends_in_joint"] = json!(true);
    end["hook_m"] = json!(0.15);
    json!([{"node_id":m.nodes[0],"below_m":0.85,"above_m":0.05,"bars":[
            joint_bar("V1a", "y", crossing, -0.45, 0.016), joint_bar("V1b", "y", 0.25, -0.45, 0.016),
            joint_bar("V2a", "z", 0.15, -0.40, 0.016)]},
        {"node_id":m.nodes[1],"below_m":0.7,"above_m":0.0,"bars":[end]}])
}

fn detail(m: &Column, bars: Vec<Value>, lower: f64, joints: Value) -> Value {
    json!({"concrete_id":m.concrete,"rule_id":m.rule,
        "segments":[{"member_id":m.segments[0],"outline_m":square(0.0, 0.4),"effective_length_m":3.0},
            {"member_id":m.segments[1],"outline_m":square(0.05, 0.35),"effective_length_m":3.0}],
        "lines":lines(lower),"bars":bars,
        "ties":[{"start_m":0.0,"end_m":3.05,"diameter_m":0.0063,"spacing_m":0.15,"path_m":square(0.025, 0.375),"hooks_m":0.1},
            {"start_m":3.05,"end_m":6.0,"diameter_m":0.0063,"spacing_m":0.15,"path_m":square(0.075, 0.325),"hooks_m":0.1}],
        "joints":joints,
        "bond_strength_pa":c(BOND),"hook_factor":c(HOOK),"minimum_hook_diameters":c(5.0),"lap_factor":c(1.5),"clear_spacing_m":c(0.025),
        "maximum_tie_spacing_m":c(0.2),"tie_spacing_side_factor":c(1.0),"tie_spacing_bar_factor":c(12.0),"minimum_tie_ratio":c(0.25),
        "restrained_distance_m":c(0.15),"minimum_steel_ratio":c(0.004),"maximum_steel_ratio":c(0.08),"neglect_slenderness":c(35.0),
        "minimum_eccentricity_m":c(0.015),"minimum_eccentricity_factor":c(0.03),"steel_density_kg_m3":c(7850.0)})
}

fn report(r: &CheckResult) -> &ColumnDetailingDetail {
    match &r.detail {
        Some(CheckDetail::ColumnDetailing(d)) => d,
        other => panic!("{other:?} {:#?}", r.verifications),
    }
}

fn at_element<'a>(r: &'a CheckResult, name: &str, element: &str) -> &'a Verification {
    r.verifications
        .iter()
        .find(|v| v.name == name && v.element == element)
        .unwrap_or_else(|| panic!("{name} em {element}: {:#?}", r.verifications))
}

fn failing(r: &CheckResult) -> Vec<&Verification> {
    r.verifications
        .iter()
        .filter(|v| v.state != CheckState::Satisfies)
        .collect()
}

fn lb(diameter: f64) -> f64 {
    diameter / 4.0 * FYD / BOND
}

fn area(diameter: f64) -> f64 {
    PI * diameter * diameter / 4.0
}

/// Momento resistente de seção retangular b x h com duas camadas iguais de
/// área `layer` a `dc` das faces, sob força normal `n` (compressão
/// negativa): parábola-retângulo com fc = 0,8·fcd = 16 MPa, aço
/// elastoplástico de 400 MPa, domínios 2 a 4 (borda em 3,5‰ ou aço em
/// 10‰), concreto deslocado pela barra comprimida.
fn hand_column_moment(b: f64, h: f64, dc: f64, layer: f64, n: f64) -> f64 {
    let fc = 16.0e6;
    let steel = |e: f64| (200.0e9 * e).clamp(-400.0e6, 400.0e6);
    let concrete = |e: f64| {
        if e <= 0.0 {
            0.0
        } else if e >= 0.002 {
            fc
        } else {
            fc * (e / 0.002) * (2.0 - e / 0.002)
        }
    };
    let d = h - dc;
    let state = |x: f64| {
        let edge = (0.01 * x / (d - x)).min(0.0035);
        let u = edge / 0.002;
        let (k1, first) = if u <= 1.0 {
            (u - u * u / 3.0, u * (2.0 / 3.0 - u / 4.0))
        } else {
            (1.0 - 1.0 / (3.0 * u), 0.5 - 1.0 / (12.0 * u * u))
        };
        let block = b * x * fc * k1;
        // Resultante a x·first/k1 da linha neutra, medida para a borda.
        let arm = h / 2.0 - (x - x * first / k1);
        let strain = |y: f64| edge * (x - y) / x;
        let force = |y: f64| layer * (steel(strain(y)) - concrete(strain(y)));
        let (top, bottom) = (force(dc), force(d));
        (
            block + top + bottom,
            block * arm + top * (h / 2.0 - dc) - bottom * (h / 2.0 - dc),
        )
    };
    let (mut lo, mut hi) = (1.0e-4, h);
    for _ in 0..200 {
        let x = (lo + hi) / 2.0;
        if state(x).0 < -n {
            lo = x;
        } else {
            hi = x;
        }
    }
    state((lo + hi) / 2.0).1
}

/// Pilar com transição, nó intermediário e nó de cobertura: esforços e
/// resistências à mão, continuidade nas faces, compatibilização das barras
/// das vigas, estribos, taxas, quantitativos e sequência executiva.
#[test]
fn column_with_a_transition_and_two_joints() {
    let directory = tempfile::tempdir().unwrap();
    let m = column(&directory);
    let id = check(
        &m.host,
        "Prumada",
        "column_detailing",
        detail(&m, base_bars(), 0.05, joints(&m, 0.15, 0.008)),
    );
    let r = one(&m.host, slender(), id);
    // Primeira ordem sem verificação de estabilidade global: o resultado
    // não conclui, mas as verificações locais existem.
    assert_eq!(
        at_element(&r, "efeitos globais", "prumada").state,
        CheckState::IncompleteData
    );
    let others: Vec<_> = failing(&r)
        .into_iter()
        .filter(|v| v.name != "efeitos globais")
        .collect();
    assert!(others.is_empty(), "{others:#?}");
    assert_eq!(r.state, CheckState::IncompleteData);
    // Base: M = 120 kN·m e N = −500 kN contra 0,4 x 0,4 com 2φ20 por face.
    // O resultado guarda a pior de cada verificação por elemento, que é
    // também a seção governante do detalhe.
    let lower = at_element(&r, "flexocompressão com barras efetivas", "trecho 1");
    close(lower.x_m.unwrap(), 0.0, 1e-12);
    close(lower.demand.unwrap(), H * 6.0, 1e-9);
    close(
        lower.limit.unwrap(),
        hand_column_moment(0.4, 0.4, 0.05, 2.0 * area(0.02), -P),
        2e-3,
    );
    let d = report(&r);
    let g = d.governing.clone().unwrap();
    close(g.position_m, 0.0, 1e-12);
    close(g.utilisation, lower.utilisation.unwrap(), 1e-12);
    // Trecho de cima: a seção governante é a face superior do nó (3,05 m),
    // M = H·2,95, com 2φ16 por face a 0,05 m das faces do 0,3 x 0,3.
    let upper = at_element(&r, "flexocompressão com barras efetivas", "trecho 2");
    close(upper.x_m.unwrap(), 3.05, 1e-12);
    close(upper.demand.unwrap(), H * 2.95, 1e-9);
    close(
        upper.limit.unwrap(),
        hand_column_moment(0.3, 0.3, 0.05, 2.0 * area(0.016), -P),
        2e-3,
    );
    // Esbeltez local: 3/(0,3/√12) abaixo de 35.
    close(
        at_element(&r, "esbeltez local", "trecho 2").demand.unwrap(),
        3.0 / (0.3 / 12.0_f64.sqrt()),
        1e-9,
    );
    // Continuidade, sem crédito de gancho nas barras do pilar: arranque
    // na fundação, barras de baixo entrando 0,88 m no nó, barras de cima
    // vindo de 2,3 m (0,75 m abaixo da face superior) e entrando 0,67 m no
    // nó de cobertura.
    let base = at_element(&r, "continuidade L1", "base");
    close(base.demand.unwrap(), 0.85, 1e-12);
    close(base.limit.unwrap(), lb(0.02), 1e-12);
    let node = m.nodes[0];
    let up = at_element(&r, "continuidade L1", &format!("nó {node}, face inferior"));
    close(up.demand.unwrap(), 0.88, 1e-12);
    close(up.limit.unwrap(), lb(0.02), 1e-12);
    let down = at_element(&r, "continuidade U1", &format!("nó {node}, face superior"));
    close(down.demand.unwrap(), 0.75, 1e-12);
    close(down.limit.unwrap(), lb(0.016), 1e-12);
    let roof = m.nodes[1];
    let top = at_element(&r, "continuidade U1", &format!("nó {roof}, face inferior"));
    close(top.demand.unwrap(), 0.67, 1e-12);
    close(top.limit.unwrap(), lb(0.016), 1e-12);
    close(
        at_element(&r, "cobrimento de topo U1", "topo")
            .demand
            .unwrap(),
        6.0 - 5.97 - 0.008,
        1e-9,
    );
    close(find(&r, "emenda L1").demand.unwrap(), 1.3, 1e-12);
    close(find(&r, "emenda L1").limit.unwrap(), 1.5 * lb(0.02), 1e-12);
    // Nó intermediário: barra da viga em y a z = 0,15 contra U1 (z = 0,1)
    // e contra L2 (z = 0,05; em y estaria a 0,35), e as duas vigas 5 cm
    // uma acima da outra.
    let joint = format!("nó {node}");
    let f = at_element(&r, "folga V1a/U1", &joint);
    close(f.demand.unwrap(), 0.05 - 0.016, 1e-12);
    let l2 = at_element(&r, "folga V1a/L2", &joint);
    close(l2.demand.unwrap(), 0.1 - 0.018, 1e-12);
    let cross = at_element(&r, "folga V1a/V2a", &joint);
    close(cross.demand.unwrap(), 0.05 - 0.016, 1e-12);
    // Nó de cobertura: φ8 terminando no nó, 0,3 − 0,02 − 0,0063 contra
    // 0,7·lb(8); cobrimento superior da barra a 0,4 m abaixo do topo.
    let roof_joint = format!("nó {roof}");
    let end = at_element(&r, "ancoragem no nó V3", &roof_joint);
    close(end.demand.unwrap(), 0.3 - 0.02 - 0.0063, 1e-12);
    close(end.limit.unwrap(), HOOK * lb(0.008), 1e-12);
    close(
        at_element(&r, "cobrimento superior V3", &roof_joint)
            .demand
            .unwrap(),
        0.4 - 0.004,
        1e-12,
    );
    // Estribos: espaçamento contra min(0,2; 0,4; 12·φ16) no trecho 1.
    let spacing = at_element(&r, "espaçamento dos estribos", "estribos 1");
    close(spacing.limit.unwrap(), 12.0 * 0.016, 1e-12);
    let corner = at_element(&r, "travamento L1", "estribos 1");
    close(corner.demand.unwrap(), 0.025 * 2.0_f64.sqrt(), 1e-9);
    let gap = at_element(&r, "folga ao estribo L1", "estribos 1");
    close(gap.demand.unwrap(), 0.025 - (0.02 + 0.0063) / 2.0, 1e-9);
    // Taxas: 4φ20 nas seções do trecho 1 (uma barra por posição); máxima
    // com as oito barras da emenda.
    close(
        at_element(&r, "taxa mínima", "trecho 1").demand.unwrap(),
        4.0 * area(0.02) / 0.16,
        1e-9,
    );
    close(
        at_element(&r, "taxa máxima", "trecho 1").demand.unwrap(),
        8.0 * area(0.02) / 0.16,
        1e-9,
    );
    // Quantitativos das barras detalhadas.
    let mark = |d_m: f64, length: f64| {
        d.marks
            .iter()
            .find(|k| (k.diameter_m - d_m).abs() < 1e-9 && (k.cut_length_m - length).abs() < 1e-9)
            .unwrap_or_else(|| panic!("{d_m} {length}: {:#?}", d.marks))
    };
    let starter = mark(0.02, 2.15);
    assert_eq!(starter.quantity, 4);
    close(starter.mass_kg, 4.0 * 2.15 * area(0.02) * 7850.0, 1e-9);
    assert_eq!(mark(0.02, 3.03 + 0.15).quantity, 4);
    assert_eq!(mark(0.016, 3.67 + 0.15).quantity, 4);
    assert_eq!(d.marks.len(), 3);
    // Estribos: 21 no trecho de 3,05 m e 19 no de cima (o da fronteira é
    // contado uma vez).
    assert_eq!(d.ties.len(), 2);
    assert_eq!((d.ties[0].quantity, d.ties[1].quantity), (21, 19));
    close(d.ties[0].cut_length_m, 4.0 * 0.35 + 0.1, 1e-12);
    close(d.ties[1].cut_length_m, 4.0 * 0.25 + 0.1, 1e-12);
    let steel: f64 = 4.0 * 2.15 * area(0.02)
        + 4.0 * 3.18 * area(0.02)
        + 4.0 * 3.82 * area(0.016)
        + 21.0 * 1.5 * area(0.0063)
        + 19.0 * 1.1 * area(0.0063);
    close(d.total_mass_kg, steel * 7850.0, 1e-9);
    // Sequência: trecho 1 até 2,15 m com arranques e barras de baixo
    // (estas são esperas); o nó até 3,05 m com as barras de cima, que são
    // esperas do trecho 2; o nó de cobertura fecha.
    let stages: Vec<(&str, f64, usize, usize)> = d
        .stages
        .iter()
        .map(|s| (s.name.as_str(), s.up_to_m, s.placed.len(), s.starters.len()))
        .collect();
    let node_name = format!("nó {node}");
    let roof_name = format!("nó {roof}");
    assert_eq!(
        stages,
        vec![
            ("trecho 1", 2.15, 8, 4),
            (node_name.as_str(), 3.05, 4, 4),
            ("trecho 2", 5.3, 0, 4),
            (roof_name.as_str(), 6.0, 0, 0)
        ]
    );
    // Desenho das duas seções.
    assert_eq!(d.drawing_svg.matches("<circle").count(), 12);
    assert_eq!(d.drawing_svg.matches("<polygon").count(), 4);
}

/// Congestionamento deliberado, continuidade interrompida na transição,
/// barras que não cabem, travamento, momento mínimo, esbeltez e recusas.
#[test]
fn congestion_missing_starters_and_bars_that_do_not_fit() {
    let directory = tempfile::tempdir().unwrap();
    let m = column(&directory);
    let run_value = |value: Value, name: &str| {
        let id = check(&m.host, name, "column_detailing", value);
        one(&m.host, slender(), id)
    };
    let run = |bars: Vec<Value>, joints: Value, name: &str| {
        run_value(detail(&m, bars, 0.05, joints), name)
    };
    let node = m.nodes[0];
    let roof = m.nodes[1];
    // Viga a 0,12 m: 0,02 − 0,016 de folga contra U1; ancoragem de φ12,5
    // no nó de cobertura: 0,2737 contra 0,7·lb(12,5) = 0,35.
    let r = run(base_bars(), joints(&m, 0.12, 0.0125), "Congestionado");
    let f = at_element(&r, "folga V1a/U1", &format!("nó {node}"));
    close(f.demand.unwrap(), 0.02 - 0.016, 1e-12);
    assert_eq!(f.state, CheckState::DoesNotSatisfy);
    let end = at_element(&r, "ancoragem no nó V3", &format!("nó {roof}"));
    close(end.limit.unwrap(), HOOK * lb(0.0125), 1e-12);
    assert_eq!(end.state, CheckState::DoesNotSatisfy);
    assert_eq!(r.state, CheckState::DoesNotSatisfy);
    // Barras de cima começando na face superior do nó: sem arranque, a
    // continuidade reprova.
    let mut none = base_bars();
    for b in none.iter_mut().skip(8) {
        b["start_m"] = json!(3.05);
    }
    let r = run(none, joints(&m, 0.15, 0.008), "Sem arranque");
    let c = at_element(&r, "continuidade U1", &format!("nó {node}, face superior"));
    close(c.demand.unwrap(), 0.0, 1e-12);
    assert_eq!(c.state, CheckState::DoesNotSatisfy);
    // Barras de baixo terminando a 2,9 m: 0,75 m no nó contra lb(20), e o
    // gancho delas não conta.
    let mut short_in = base_bars();
    for k in [1, 3, 5, 7] {
        short_in[k]["end_m"] = json!(2.9);
    }
    let r = run(short_in, joints(&m, 0.15, 0.008), "Curta no nó");
    let c = at_element(&r, "continuidade L1", &format!("nó {node}, face inferior"));
    close(c.demand.unwrap(), 0.75, 1e-12);
    close(c.limit.unwrap(), lb(0.02), 1e-12);
    assert_eq!(c.state, CheckState::DoesNotSatisfy);
    // Barras de baixo seguindo retas até o topo: não cabem no 0,3 x 0,3;
    // o trecho 2 fica impedido, o trecho 1 continua verificado.
    let mut through = base_bars();
    for k in [1, 3, 5, 7] {
        through[k]["end_m"] = json!(5.97);
    }
    let r = run(through, joints(&m, 0.15, 0.008), "Reta");
    let p = at_element(&r, "posição L1", "trecho 2");
    assert_eq!(p.state, CheckState::DoesNotSatisfy);
    assert!(
        r.verifications
            .iter()
            .all(|v| !(v.name.starts_with("flexocompressão") && v.element == "trecho 2"))
    );
    assert!(
        at_element(&r, "flexocompressão com barras efetivas", "trecho 1")
            .demand
            .is_some()
    );
    // Arranque curto na fundação: 0,5 m contra lb(20).
    let mut short = base_bars();
    for k in [0, 2, 4, 6] {
        short[k]["start_m"] = json!(-0.5);
    }
    let r = run(short, joints(&m, 0.15, 0.008), "Arranque curto");
    let c = at_element(&r, "continuidade L1", "base");
    close(c.demand.unwrap(), 0.5, 1e-12);
    assert_eq!(c.state, CheckState::DoesNotSatisfy);
    // Barra central M: o vértice alinhado do estribo não é canto; com um
    // grampo passando por ela, fica travada.
    let mut middle = base_bars();
    middle.push(bar("M", 0.02, 0.0, 3.03, [0.0, 0.0]));
    let mut value = detail(&m, middle.clone(), 0.05, joints(&m, 0.15, 0.008));
    value["ties"][0]["path_m"] = json!([
        [0.025, 0.025],
        [0.2, 0.025],
        [0.375, 0.025],
        [0.375, 0.375],
        [0.025, 0.375]
    ]);
    let r = run_value(value.clone(), "Sem grampo");
    let loose = at_element(&r, "travamento M", "estribos 1");
    close(loose.demand.unwrap(), 0.175_f64.hypot(0.025), 1e-9);
    assert_eq!(loose.state, CheckState::DoesNotSatisfy);
    value["ties"][0]["cross_ties_m"] = json!([[[0.2, 0.025], [0.2, 0.375]]]);
    let r = run_value(value, "Com grampo");
    let held = at_element(&r, "travamento M", "estribos 1");
    close(held.demand.unwrap(), 0.025, 1e-9);
    assert_eq!(held.state, CheckState::Satisfies);
    let d = report(&r);
    let cross = d
        .ties
        .iter()
        .find(|t| (t.cut_length_m - 0.45).abs() < 1e-9)
        .unwrap_or_else(|| panic!("{:#?}", d.ties));
    assert_eq!(cross.quantity, 21);
    // Momento mínimo com excentricidade de 0,3 m: governa sobre os
    // 120 kN·m, sozinho numa direção.
    let mut value = detail(&m, base_bars(), 0.05, joints(&m, 0.15, 0.008));
    value["minimum_eccentricity_m"] = super::c(0.3);
    let r = run_value(value, "Excentricidade");
    let least = at_element(&r, "flexocompressão com barras efetivas", "trecho 1");
    close(least.demand.unwrap(), P * (0.3 + 0.03 * 0.4), 1e-9);
    close(
        least.limit.unwrap(),
        hand_column_moment(0.4, 0.4, 0.05, 2.0 * area(0.02), -P),
        2e-3,
    );
    // Momento mínimo nos dois sentidos: com as barras de uma face
    // interrompidas a 1,8 m, o arranjo e o seu espelho dão a mesma
    // utilização governante.
    let cut = |first: usize, second: usize| {
        let mut bars = base_bars();
        for k in [first, second] {
            bars[k]["end_m"] = json!(1.8);
        }
        let mut value = detail(&m, bars, 0.05, joints(&m, 0.15, 0.008));
        value["minimum_eccentricity_m"] = super::c(0.3);
        value
    };
    let below = run_value(cut(1, 3), "Face de baixo");
    let above = run_value(cut(5, 7), "Face de cima");
    let worst = |r: &CheckResult| {
        at_element(r, "flexocompressão com barras efetivas", "trecho 1")
            .utilisation
            .unwrap()
    };
    assert!(worst(&below) > 1.0, "{}", worst(&below));
    close(worst(&below), worst(&above), 1e-6);
    // A taxa mínima é conferida em todas as seções: de 1,8 a 2,15 m só
    // três posições.
    let mut gone = base_bars();
    gone[1]["end_m"] = json!(1.8);
    let r = run(gone, joints(&m, 0.15, 0.008), "Barra interrompida");
    let rate = at_element(&r, "taxa mínima", "trecho 1");
    close(rate.demand.unwrap(), 3.0 * area(0.02) / 0.16, 1e-9);
    assert!(rate.x_m.unwrap() >= 1.8);
    // Nó de cobertura 0,1 m acima do nó: os estribos que param no nó
    // deixam o topo sem estribos.
    let mut high = joints(&m, 0.15, 0.008);
    high[1]["above_m"] = json!(0.1);
    let r = run(base_bars(), high, "Topo sem estribos");
    let open = at_element(&r, "estribos", "prumada");
    assert_eq!(open.state, CheckState::IncompleteData);
    close(open.x_m.unwrap(), 6.0, 1e-9);
    // Trecho de cima com comprimento equivalente de 6 m: esbeltez 69,3
    // acima de 35, fora do domínio deste detalhamento.
    let mut value = detail(&m, base_bars(), 0.05, joints(&m, 0.15, 0.008));
    value["segments"][1]["effective_length_m"] = json!(6.0);
    let r = run_value(value, "Esbelto");
    let slim = at_element(&r, "esbeltez local", "trecho 2");
    assert_eq!(slim.state, CheckState::OutOfDomain);
    // Recusas na gravação e dados incompletos.
    let refused = |value: Value| {
        basis(
            &m.host,
            json!({"operation":"put_check","id":Uuid::new_v4(),"check":{"name":"Recusa","kind":{"column_detailing":value}}}),
        )
        .unwrap_err()
        .to_string()
    };
    let mut outside = joints(&m, 0.15, 0.008);
    outside[0]["bars"][0]["elevation_m"] = json!(0.3);
    let e = refused(detail(&m, base_bars(), 0.05, outside));
    assert!(e.contains("fora da altura do nó"), "{e}");
    let mut overlap = detail(&m, base_bars(), 0.05, joints(&m, 0.15, 0.008));
    overlap["ties"][1]["start_m"] = json!(3.0);
    let e = refused(overlap);
    assert!(e.contains("estribos sobrepostos"), "{e}");
    let mut hollow = detail(&m, base_bars(), 0.05, joints(&m, 0.15, 0.008));
    hollow["segments"][0]["outline_m"] =
        json!([[0.0, 0.0], [0.4, 0.0], [0.4, 0.4], [0.2, 0.2], [0.0, 0.4]]);
    let e = refused(hollow);
    assert!(e.contains("convexo"), "{e}");
    let mut deep = joints(&m, 0.15, 0.008);
    deep[0]["below_m"] = json!(1.6);
    deep[0]["bars"] = json!([]);
    let r = run(base_bars(), deep, "Nó fundo");
    assert_eq!(r.state, CheckState::IncompleteData);
    assert!(r.detail.is_none(), "{r:#?}");
}

/// A troca de arranjo muda a altura útil e o resultado depois da nova
/// execução; as barras mais para dentro ficam perto demais das de cima.
#[test]
fn changing_the_arrangement_updates_the_effective_depth() {
    let directory = tempfile::tempdir().unwrap();
    let m = column(&directory);
    let value = |lower: f64| detail(&m, base_bars(), lower, joints(&m, 0.15, 0.008));
    let id = check(&m.host, "Prumada", "column_detailing", value(0.05));
    let before = one(&m.host, slender(), id);
    let g = report(&before).governing.clone().unwrap();
    close(g.position_m, 0.0, 1e-12);
    close(g.effective_depth_m, 0.35, 1e-9);
    basis(
        &m.host,
        json!({"operation":"put_check","id":id,"check":{"name":"Prumada","kind":{"column_detailing":value(0.07)}}}),
    )
    .unwrap();
    let after = one(&m.host, slender(), id);
    let h = report(&after).governing.clone().unwrap();
    close(h.effective_depth_m, 0.33, 1e-9);
    assert!(h.utilisation > g.utilisation, "{g:?} {h:?}");
    close(
        at_element(&after, "flexocompressão com barras efetivas", "trecho 1")
            .limit
            .unwrap(),
        hand_column_moment(0.4, 0.4, 0.07, 2.0 * area(0.02), -P),
        2e-3,
    );
    // L1 a (0,07; 0,07) e U1 a (0,1; 0,1): 0,03·√2 − 0,018 de folga.
    let s = at_element(&after, "espaçamento L1/U1", "trecho 1");
    close(s.demand.unwrap(), 0.03 * 2.0_f64.sqrt() - 0.018, 1e-9);
    assert_eq!(s.state, CheckState::DoesNotSatisfy);
}

/// Seção retangular: a direção da barra da viga escolhe a largura do nó e a
/// face do cobrimento; viga chegando sem nó declarado e trecho horizontal.
#[test]
fn rectangular_joint_reads_the_bar_direction() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let ids = setup(&host, 0.4, 0.25);
    let beam = setup(&host, 0.2, 0.4);
    let (col, base, top) = member(&host, "column", ids, at([0.0; 3]), at([0.0, 0.0, 3.0]));
    let (girder, _, _) = member(
        &host,
        "beam",
        beam,
        json!({"point":"node","node_id":top}),
        at([2.0, 0.0, 3.0]),
    );
    support(&host, base, [true; 6]);
    put(
        &host,
        "action",
        action(
            "Topo",
            "permanent_finish",
            "permanent",
            json!([{"member_point":{"member_id":col,"distance_m":3.0,"force_n":[H, 0.0, -P]}}]),
        ),
    );
    let rule = put_rule(&host, "ELU", "ultimate_normal", 1.0, &[], None);
    let concrete = put(&host, "concrete", concrete_input(30.0e6));
    let rectangle = json!([[0.0, 0.0], [0.4, 0.0], [0.4, 0.25], [0.0, 0.25]]);
    let bars: Vec<Value> = ["A", "B", "C", "D"]
        .iter()
        .map(|l| bar(l, 0.016, -0.7, 2.97, [0.0, 0.0]))
        .collect();
    let value = |member: Uuid, joints: Value| {
        json!({"concrete_id":concrete,"rule_id":rule,
            "segments":[{"member_id":member,"outline_m":rectangle,"effective_length_m":3.0}],
            "lines":[{"name":"A","position_m":[0.05, 0.05]},{"name":"B","position_m":[0.35, 0.05]},{"name":"C","position_m":[0.35, 0.2]},{"name":"D","position_m":[0.05, 0.2]}],
            "bars":bars,
            "ties":[{"start_m":0.0,"end_m":3.0,"diameter_m":0.0063,"spacing_m":0.15,"path_m":[[0.025, 0.025], [0.375, 0.025], [0.375, 0.225], [0.025, 0.225]],"hooks_m":0.1}],
            "joints":joints,
            "bond_strength_pa":c(BOND),"hook_factor":c(HOOK),"minimum_hook_diameters":c(5.0),"lap_factor":c(1.5),"clear_spacing_m":c(0.025),
            "maximum_tie_spacing_m":c(0.2),"tie_spacing_side_factor":c(1.0),"tie_spacing_bar_factor":c(12.0),"minimum_tie_ratio":c(0.25),
            "restrained_distance_m":c(0.15),"minimum_steel_ratio":c(0.004),"maximum_steel_ratio":c(0.08),"neglect_slenderness":c(50.0),
            "minimum_eccentricity_m":c(0.015),"minimum_eccentricity_factor":c(0.03),"steel_density_kg_m3":c(7850.0)})
    };
    // Viga chegando ao topo sem o nó declarado: dados incompletos.
    let id = check(&host, "Sem nó", "column_detailing", value(col, json!([])));
    let r = one(&host, slender(), id);
    let missing = at_element(&r, "dados do nó", &format!("nó {top}"));
    assert_eq!(missing.state, CheckState::IncompleteData);
    // Barra em y (largura 0,4) e barra em z (largura 0,25), φ10 com gancho,
    // terminando no nó: 0,4 − 0,0263 aprova e 0,25 − 0,0263 reprova contra
    // 0,7·lb(10) = 0,28. Cobrimento de Vy pela face em z: 0,1 − 0,005 − 0,0063.
    let mut vy = joint_bar("Vy", "y", 0.15, -0.3, 0.01);
    vy["ends_in_joint"] = json!(true);
    vy["hook_m"] = json!(0.15);
    let mut vz = joint_bar("Vz", "z", 0.2, -0.35, 0.01);
    vz["ends_in_joint"] = json!(true);
    vz["hook_m"] = json!(0.15);
    let joints = json!([{"node_id":top,"below_m":0.7,"above_m":0.0,"bars":[vy, vz]}]);
    let id = check(&host, "Nó", "column_detailing", value(col, joints));
    let r = one(&host, slender(), id);
    let element = format!("nó {top}");
    let wide = at_element(&r, "ancoragem no nó Vy", &element);
    close(wide.demand.unwrap(), 0.4 - 0.02 - 0.0063, 1e-12);
    assert_eq!(wide.state, CheckState::Satisfies);
    let narrow = at_element(&r, "ancoragem no nó Vz", &element);
    close(narrow.demand.unwrap(), 0.25 - 0.02 - 0.0063, 1e-12);
    close(narrow.limit.unwrap(), HOOK * lb(0.01), 1e-12);
    assert_eq!(narrow.state, CheckState::DoesNotSatisfy);
    close(
        at_element(&r, "cobrimento Vy", &element).demand.unwrap(),
        0.1 - 0.005 - 0.0063,
        1e-12,
    );
    close(
        at_element(&r, "cobrimento Vz", &element).demand.unwrap(),
        0.2 - 0.005 - 0.0063,
        1e-12,
    );
    assert!(r.verifications.iter().all(|v| v.name != "dados do nó"));
    // A viga horizontal não é trecho de pilar.
    let id = check(
        &host,
        "Horizontal",
        "column_detailing",
        value(girder, json!([])),
    );
    let r = one(&host, slender(), id);
    assert_eq!(r.state, CheckState::OutOfDomain);
    assert!(r.detail.is_none());
}
