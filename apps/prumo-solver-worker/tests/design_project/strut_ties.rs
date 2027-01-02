//! PRU-050: bielas e tirantes com cargas vindas do modelo analítico. Cada
//! região é modelada também por barras analíticas próprias (finas, para que
//! trabalhem quase só por força normal), e as cargas da região são as
//! extremidades das outras barras e as reações dos apoios dentro dela.
//! Casos: consolo, viga-parede com e sem abertura, raiz de balanço e quebra
//! de escada. Referências à mão, escritas aqui a partir do equilíbrio dos
//! nós.
use super::checks::{check, concrete_input, find, one, put_rule};
use super::*;
use prumo_mechanics::verification::CheckState;

const P: f64 = 200.0e3;
const H: f64 = 20.0e3;
const COLUMN: f64 = 500.0e3;
const T: f64 = 0.3;

struct Model {
    post: Uuid,
    column: Uuid,
    corbel: [Uuid; 2],
    ac: Uuid,
    plate: [Uuid; 2],
    /// Nós analíticos B e C do consolo, L e R da viga-parede.
    b: Uuid,
    c: Uuid,
    l: Uuid,
    r: Uuid,
    rule: Uuid,
    concrete: Uuid,
}

fn node(id: Uuid) -> Value {
    json!({"point":"node","node_id":id})
}

fn source_end(member: Uuid, end: &str) -> Value {
    json!({"kind":"member_end","member_id":member,"member_end":end})
}

fn source_support(node: Uuid) -> Value {
    json!({"kind":"support","node_id":node})
}

/// Consolo no plano y = 0 e viga-parede no plano y = 5.
fn model(host: &ProjectService) -> Model {
    let big = setup(host, 0.2, 0.2);
    let small = setup(host, 0.02, 0.02);
    let slender = setup(host, 0.05, 0.05);
    // Montante do topo (−0,1; 0; 3) a A (0,2; 0; 0): eixo ∝ (0,1; 0; −1),
    // carga no topo ao longo do eixo, só força normal.
    let (post, _, a) = member(
        host,
        "column",
        big,
        at([-0.1, 0.0, 3.0]),
        at([0.2, 0.0, 0.0]),
    );
    let (ab, _, b) = member(host, "beam", small, node(a), at([0.0, 0.0, 0.0]));
    let (ac, _, c) = member(host, "beam", small, node(a), at([0.0, 0.0, -0.4]));
    support(host, b, [true, true, true, true, false, true]);
    support(host, c, [true, true, true, false, false, false]);
    // Pilar sobre T (2; 5; 1,6); a viga-parede vai de L (0; 5; 0) a
    // R (4; 5; 0), móvel em x: reações verticais P/2 pela estática.
    let (column, _, t) = member(
        host,
        "column",
        big,
        at([2.0, 5.0, 4.6]),
        at([2.0, 5.0, 1.6]),
    );
    let (tl, _, l) = member(host, "beam", slender, node(t), at([0.0, 5.0, 0.0]));
    let (tr, _, r) = member(host, "beam", slender, node(t), at([4.0, 5.0, 0.0]));
    support(host, l, [true, true, true, true, false, true]);
    support(host, r, [false, true, true, false, false, false]);
    put(
        host,
        "action",
        action(
            "Cargas",
            "permanent_finish",
            "permanent",
            json!([{"member_point":{"member_id":post,"distance_m":0.0,"force_n":[H, 0.0, -P]}},
                {"member_point":{"member_id":column,"distance_m":0.0,"force_n":[0.0, 0.0, -COLUMN]}}]),
        ),
    );
    Model {
        post,
        column,
        corbel: [ab, ac],
        ac,
        plate: [tl, tr],
        b,
        c,
        l,
        r,
        rule: put_rule(host, "ELU", "ultimate_normal", 1.0, &[], None),
        concrete: put(host, "concrete", concrete_input(30.0e6)),
    }
}

fn coefficients(mut v: Value) -> Value {
    for (k, x) in [
        ("strut_factor_prismatic", 0.85),
        ("strut_factor_bottle", 0.6),
        ("node_factor_ccc", 0.85),
        ("node_factor_cct", 0.72),
        ("node_factor_ctt", 0.6),
        ("bond_strength_pa", 2.5e6),
        ("minimum_angle_deg", 30.0),
        ("balance_tolerance", 0.01),
    ] {
        v[k] = c(x);
    }
    v["minimum_anchorage"] = json!([c(0.3), c(10.0), c(0.1)]);
    v
}

fn frame(y: f64) -> Value {
    json!({"origin_m":[0.0,y,0.0],"u":[1.0,0.0,0.0],"v":[0.0,0.0,1.0]})
}

fn corbel(m: &Model, anchorage: f64, cct: f64) -> Value {
    let mut v = coefficients(json!({"concrete_id":m.concrete,"rule_id":m.rule,
        "frame":frame(0.0),"thickness_m":T,
        "outline":[[-0.3,-0.8],[0.0,-0.8],[0.35,-0.3],[0.35,0.0],[-0.3,0.0]],
        "nodes":[{"name":"A","position_m":[0.2,0.0],"bearing_width_m":0.15},
            {"name":"B","position_m":[0.0,0.0],"bearing_width_m":0.3,"support":{"kind":"pin"}},
            {"name":"C","position_m":[0.0,-0.4],"bearing_width_m":0.3,"support":{"kind":"pin"}}],
        "members":[{"name":"AB","nodes":["A","B"],"role":"tie","steel_area_m2":4.0e-4,"bar_diameter_m":0.0125,"anchorage_m":[anchorage, 0.5]},
            {"name":"AC","nodes":["A","C"],"role":"strut","width_m":0.15,"shape":"bottle"}],
        "loads":[{"node":"A","source":source_end(m.post, "end")},
            {"node":"B","source":source_support(m.b)},
            {"node":"C","source":source_support(m.c)}],
        "region_members":m.corbel}));
    v["node_factor_cct"] = c(cct);
    v
}

fn detail(r: &CheckResult) -> &StrutTieDetail {
    match &r.detail {
        Some(CheckDetail::StrutTie(d)) => d,
        other => panic!("{other:?} {:#?}", r.verifications),
    }
}

fn note(r: &CheckResult) -> String {
    r.verifications[0].note.clone().unwrap_or_default()
}

#[test]
fn corbel_forces_nodes_and_anchorage() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let m = model(&host);
    let id = check(&host, "Consolo", "strut_tie", corbel(&m, 0.4, 0.72));
    let r = one(&host, LinearAnalysisOptions::default(), id);
    assert_eq!(r.state, CheckState::Satisfies, "{:#?}", r.verifications);
    let d = detail(&r);
    let k = &d.combinations[0];
    // A força da extremidade do montante sobre o nó: (H, −P) no plano.
    close(k.loads_n[0][0], H, 1e-6);
    close(k.loads_n[0][1], -P, 1e-6);
    // As reações analíticas em B e C fecham o equilíbrio: os apoios do
    // modelo ficam quase sem reação.
    for (_, reaction) in &k.reactions_n {
        assert!(reaction[0].hypot(reaction[1]) < 0.01 * P, "{k:?}");
    }
    // À mão: tirante P·a/z + H = 120 kN; biela P·√(a² + z²)/z.
    let (a, z) = (0.2, 0.4);
    close(k.forces_n[0], P * a / z + H, 1e-6);
    close(k.forces_n[1], -P * (a * a + z * z).sqrt() / z, 1e-6);
    assert!(k.residual_n < 1e-3);
    assert_eq!(k.node_kinds, ["CCT", "CCT", "CCC"]);
    let fcd = d.basis.strengths.design_pa;
    let fyd = d.basis.steel_design_pa;
    let tie = find(&r, "tirante AB");
    close(tie.limit.unwrap(), 4.0e-4 * fyd, 1e-12);
    let strut = find(&r, "biela AC");
    close(
        strut.demand.unwrap(),
        P * (a * a + z * z).sqrt() / z / (0.15 * T),
        1e-6,
    );
    close(strut.limit.unwrap(), 0.6 * fcd, 1e-12);
    // Apoio do nó A: |carga| sobre 0,15 × 0,3.
    let bearing = find(&r, "nó A CCT apoio");
    close(bearing.demand.unwrap(), H.hypot(P) / (0.15 * T), 1e-6);
    close(bearing.limit.unwrap(), 0.72 * fcd, 1e-12);
    // Apoio do nó C: a reação analítica ≈ biela, sobre 0,3 × 0,3; nó CCC.
    let support_c = find(&r, "nó C CCC apoio");
    close(
        support_c.demand.unwrap(),
        P * (a * a + z * z).sqrt() / z / (0.3 * T),
        1e-2,
    );
    close(support_c.limit.unwrap(), 0.85 * fcd, 1e-12);
    // Ancoragem em A: φ/4·σs/fbd = 0,0125/4·(120 kN/4 cm²)/2,5 MPa = 0,375 m,
    // acima dos mínimos (0,3·φ/4·fyd/fbd, 10φ e 0,1 m).
    let anchor = find(&r, "ancoragem AB em A");
    close(
        anchor.limit.unwrap(),
        0.0125 / 4.0 * (120.0e3 / 4.0e-4) / 2.5e6,
        1e-6,
    );
    // Ângulo em A: atan(z/a).
    close(
        find(&r, "ângulo AC / AB em A").demand.unwrap(),
        (z / a).atan().to_degrees(),
        1e-9,
    );

    // Tirante suficiente, ancoragem curta: reprovado.
    let id2 = check(
        &host,
        "Consolo ancoragem",
        "strut_tie",
        corbel(&m, 0.2, 0.72),
    );
    let r2 = one(&host, LinearAnalysisOptions::default(), id2);
    assert_eq!(r2.state, CheckState::DoesNotSatisfy);
    assert_eq!(find(&r2, "tirante AB").state, CheckState::Satisfies);
    assert_eq!(
        find(&r2, "ancoragem AB em A").state,
        CheckState::DoesNotSatisfy
    );
    // Mínimo absoluto de 0,45 m acima de φ/4·σs/fbd: governa e reprova.
    let mut least = corbel(&m, 0.4, 0.72);
    least["minimum_anchorage"][2] = c(0.45);
    let id_least = check(&host, "Consolo mínimo", "strut_tie", least);
    let a_least = one(&host, LinearAnalysisOptions::default(), id_least);
    let anchor_least = find(&a_least, "ancoragem AB em A");
    close(anchor_least.limit.unwrap(), 0.45, 1e-12);
    assert_eq!(anchor_least.state, CheckState::DoesNotSatisfy);
    // Fração do comprimento com fyd: 0,8·0,0125/4·fyd/fbd.
    let mut share = corbel(&m, 0.4, 0.72);
    share["minimum_anchorage"][0] = c(0.8);
    let id_share = check(&host, "Consolo fração", "strut_tie", share);
    close(
        find(
            &one(&host, LinearAnalysisOptions::default(), id_share),
            "ancoragem AB em A",
        )
        .limit
        .unwrap(),
        0.8 * 0.0125 / 4.0 * fyd / 2.5e6,
        1e-9,
    );
    // Múltiplo da bitola: 40φ.
    let mut times = corbel(&m, 0.4, 0.72);
    times["minimum_anchorage"][1] = c(40.0);
    let id_times = check(&host, "Consolo bitolas", "strut_tie", times);
    close(
        find(
            &one(&host, LinearAnalysisOptions::default(), id_times),
            "ancoragem AB em A",
        )
        .limit
        .unwrap(),
        40.0 * 0.0125,
        1e-9,
    );
    // Tirante e biela suficientes, nó fraco: reprovado no nó.
    let id3 = check(&host, "Consolo nó", "strut_tie", corbel(&m, 0.4, 0.2));
    let r3 = one(&host, LinearAnalysisOptions::default(), id3);
    assert_eq!(r3.state, CheckState::DoesNotSatisfy);
    assert_eq!(find(&r3, "biela AC").state, CheckState::Satisfies);
    assert_eq!(
        find(&r3, "nó A CCT biela AC").state,
        CheckState::DoesNotSatisfy
    );
    // Tirante sem ancoragem declarada e sem continuação: dados incompletos.
    let mut open = corbel(&m, 0.4, 0.72);
    open["members"][0]["anchorage_m"] = json!([null, 0.5]);
    let id4 = check(&host, "Consolo sem ancoragem", "strut_tie", open);
    assert_eq!(
        find(
            &one(&host, LinearAnalysisOptions::default(), id4),
            "ancoragem AB em A"
        )
        .state,
        CheckState::IncompleteData
    );
    // Papéis trocados: biela tracionada e tirante comprimido reprovam.
    let mut swapped = corbel(&m, 0.4, 0.72);
    swapped["members"] = json!([{"name":"AB","nodes":["A","B"],"role":"strut","width_m":0.15,"shape":"prismatic"},
        {"name":"AC","nodes":["A","C"],"role":"tie","steel_area_m2":4.0e-4,"bar_diameter_m":0.0125,"anchorage_m":[0.5, 0.5]}]);
    let id5 = check(&host, "Consolo trocado", "strut_tie", swapped);
    let r5 = one(&host, LinearAnalysisOptions::default(), id5);
    assert_eq!(find(&r5, "biela AB").state, CheckState::DoesNotSatisfy);
    assert_eq!(find(&r5, "tirante AC").state, CheckState::DoesNotSatisfy);
    // Nó da carga fora da extremidade do montante: dados incompletos.
    let mut moved = corbel(&m, 0.4, 0.72);
    moved["nodes"][0]["position_m"] = json!([0.25, 0.0]);
    let id6 = check(&host, "Consolo deslocado", "strut_tie", moved);
    assert_eq!(
        one(&host, LinearAnalysisOptions::default(), id6).state,
        CheckState::IncompleteData
    );
    // Apoio analítico C esquecido: a reação dele entra na região.
    let mut forgotten = corbel(&m, 0.4, 0.72);
    forgotten["loads"].as_array_mut().unwrap().pop();
    let id7 = check(&host, "Consolo sem C", "strut_tie", forgotten);
    let r7 = one(&host, LinearAnalysisOptions::default(), id7);
    assert_eq!(r7.state, CheckState::IncompleteData);
    assert!(
        note(&r7).contains("apoio analítico"),
        "{:?}",
        r7.verifications
    );
    // Montante esquecido: a extremidade dele chega à região.
    let mut no_post = corbel(&m, 0.4, 0.72);
    no_post["loads"].as_array_mut().unwrap().remove(0);
    let id8 = check(&host, "Consolo sem montante", "strut_tie", no_post);
    let r8 = one(&host, LinearAnalysisOptions::default(), id8);
    assert_eq!(r8.state, CheckState::IncompleteData);
    assert!(
        note(&r8).contains("sem carga declarada"),
        "{:?}",
        r8.verifications
    );
    // Carga aplicada na barra da própria região: as cargas declaradas não
    // se equilibram e o apoio do modelo passaria a levá-la.
    // Carga na própria barra AC do consolo, numa regra à parte.
    put(
        &host,
        "action",
        action(
            "Carga na região",
            "occupancy",
            "variable",
            json!([{"member_point":{"member_id":m.ac,"distance_m":0.2,"force_n":[0.0, 0.0, -50.0e3]}}]),
        ),
    );
    let rule2 = put_rule(
        &host,
        "ELU com região",
        "ultimate_normal",
        1.0,
        &[("occupancy", 1.0, 1.0)],
        None,
    );
    let mut loaded = corbel(&m, 0.4, 0.72);
    loaded["rule_id"] = json!(rule2);
    let id9 = check(&host, "Consolo carregado", "strut_tie", loaded);
    let r9 = one(&host, LinearAnalysisOptions::default(), id9);
    assert_eq!(r9.state, CheckState::IncompleteData);
    assert!(
        note(&r9).contains("não se equilibram"),
        "{:?}",
        r9.verifications
    );
    // Apoio do modelo num nó sem barra: recusado na gravação.
    let mut shortcut = corbel(&m, 0.4, 0.72);
    shortcut["nodes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"X","position_m":[0.1,-0.1],"support":{"kind":"pin"}}));
    let refused = basis(
        &host,
        json!({"operation":"put_check","id":Uuid::new_v4(),"check":{"name":"Atalho","kind":{"strut_tie":shortcut}}}),
    );
    assert!(refused.unwrap_err().to_string().contains("sem barra"));
    // A mesma extremidade declarada duas vezes: recusada na gravação.
    let mut twice = corbel(&m, 0.4, 0.72);
    twice["loads"]
        .as_array_mut()
        .unwrap()
        .push(json!({"node":"B","source":source_end(m.post, "end")}));
    let repeated = basis(
        &host,
        json!({"operation":"put_check","id":Uuid::new_v4(),"check":{"name":"Duas vezes","kind":{"strut_tie":twice}}}),
    );
    assert!(repeated.unwrap_err().to_string().contains("repetid"));
    let refuse = |name: &str, input: Value, needle: &str| {
        let e = basis(
            &host,
            json!({"operation":"put_check","id":Uuid::new_v4(),"check":{"name":name,"kind":{"strut_tie":input}}}),
        )
        .unwrap_err()
        .to_string();
        assert!(e.contains(needle), "{e}");
    };
    // Barra da própria região usada como carga.
    let mut own = corbel(&m, 0.4, 0.72);
    own["loads"][0]["source"] = source_end(m.corbel[0], "start");
    refuse("Própria", own, "própria região");
    // Contorno em laço: arestas que se cruzam.
    let mut bow = corbel(&m, 0.4, 0.72);
    bow["outline"] = json!([[-0.3, -0.8], [0.35, 0.0], [0.35, -0.8], [-0.3, 0.0]]);
    refuse("Laço", bow, "se cruzam");
    // Abertura fora do contorno.
    let mut away = corbel(&m, 0.4, 0.72);
    away["openings"] = json!([[[1.0, 1.0], [1.1, 1.0], [1.1, 1.1]]]);
    refuse("Fora", away, "fora do contorno");
}

fn strut(name: &str, a: &str, b: &str) -> Value {
    json!({"name":name,"nodes":[a,b],"role":"strut","width_m":0.3,"shape":"bottle"})
}
fn tie(name: &str, a: &str, b: &str, anchorage: [Option<f64>; 2]) -> Value {
    json!({"name":name,"nodes":[a,b],"role":"tie","steel_area_m2":2.5e-3,"bar_diameter_m":0.016,"anchorage_m":anchorage})
}
const BOTH: [Option<f64>; 2] = [Some(0.8), Some(0.8)];

fn plate(m: &Model, opening: bool, extra: Value, members: Value) -> Value {
    let mut nodes = json!([{"name":"L","position_m":[0.0,0.0],"bearing_width_m":0.3,"support":{"kind":"pin"}},
        {"name":"R","position_m":[4.0,0.0],"bearing_width_m":0.3,"support":{"kind":"roller","direction":[0.0,1.0]}},
        {"name":"T","position_m":[2.0,1.6],"bearing_width_m":0.3}]);
    nodes
        .as_array_mut()
        .unwrap()
        .extend(extra.as_array().unwrap().iter().cloned());
    let openings = if opening {
        json!([[[0.8, 0.6], [1.2, 0.6], [1.2, 1.0], [0.8, 1.0]]])
    } else {
        json!([])
    };
    coefficients(json!({"concrete_id":m.concrete,"rule_id":m.rule,
        "frame":frame(5.0),"thickness_m":T,
        "outline":[[0.0,0.0],[4.0,0.0],[4.0,1.6],[0.0,1.6]],"openings":openings,
        "nodes":nodes,"members":members,
        "loads":[{"node":"T","source":source_end(m.column, "end")},
            {"node":"L","source":source_support(m.l)},
            {"node":"R","source":source_support(m.r)}],
        "region_members":m.plate}))
}

fn direct(m: &Model, opening: bool) -> Value {
    plate(
        m,
        opening,
        json!([]),
        json!([
            strut("LT", "L", "T"),
            strut("RT", "R", "T"),
            tie("LR", "L", "R", BOTH)
        ]),
    )
}

fn around(m: &Model) -> Value {
    plate(
        m,
        true,
        json!([{"name":"D","position_m":[0.0,1.6]}]),
        json!([
            strut("TR", "T", "R"),
            strut("TD", "T", "D"),
            tie("DR", "D", "R", BOTH),
            strut("DL", "D", "L"),
            tie("LR", "L", "R", BOTH)
        ]),
    )
}

#[test]
fn deep_beam_with_an_opening_needs_a_model_around_it() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let m = model(&host);
    // Biela direta L–T atravessa a abertura: recusada.
    let id = check(&host, "Viga-parede direta", "strut_tie", direct(&m, true));
    let r = one(&host, LinearAnalysisOptions::default(), id);
    assert_eq!(r.state, CheckState::IncompleteData);
    assert!(note(&r).contains("abertura"), "{:?}", r.verifications);
    // Sem a abertura, o modelo direto dá o tirante P·L/(4z); as reações
    // analíticas P/2 entram em L e R.
    let id2 = check(
        &host,
        "Viga-parede sem abertura",
        "strut_tie",
        direct(&m, false),
    );
    let r2 = one(&host, LinearAnalysisOptions::default(), id2);
    let k2 = &detail(&r2).combinations[0];
    close(k2.forces_n[2], COLUMN * 4.0 / (4.0 * 1.6), 1e-6);
    close(k2.loads_n[0][1], COLUMN / 2.0, 1e-6);
    close(k2.loads_n[1][1], COLUMN / 2.0, 1e-6);
    assert_eq!(r2.state, CheckState::Satisfies, "{:#?}", r2.verifications);
    // Modelo que contorna a abertura pelo nó D (0; 1,6). À mão, nó T:
    // F_TR = −P·|TR|/1,6, F_TD = F_TR·2/|TR| = −1,25 P; nó D:
    // F_DR = 1,25 P·|DR|/4, F_DL = −F_DR·1,6/|DR| = −0,5 P; F_LR = 0.
    let id3 = check(&host, "Viga-parede contornando", "strut_tie", around(&m));
    let r3 = one(&host, LinearAnalysisOptions::default(), id3);
    let k3 = &detail(&r3).combinations[0];
    let tr = 2.0_f64.hypot(1.6);
    let dr = 4.0_f64.hypot(1.6);
    close(k3.forces_n[0], -COLUMN * tr / 1.6, 1e-6);
    close(k3.forces_n[1], -1.25 * COLUMN, 1e-6);
    close(k3.forces_n[2], 1.25 * COLUMN * dr / 4.0, 1e-6);
    close(k3.forces_n[3], -0.5 * COLUMN, 1e-6);
    assert!(k3.forces_n[4].abs() < 1e-6 * COLUMN);
    // D: um tirante ativo (DR) e duas bielas, nó CCT.
    assert_eq!(k3.node_kinds[3], "CCT");
    // O modelo fecha o equilíbrio, mas o tirante DR chega quase deitado:
    // atan(1,6/4) = 21,8° em D e atan(1,6/2) − atan(1,6/4) = 16,9° em R,
    // abaixo de 30°. Reprovado.
    assert_eq!(
        r3.state,
        CheckState::DoesNotSatisfy,
        "{:#?}",
        r3.verifications
    );
    let at_d = find(&r3, "ângulo TD / DR em D");
    close(
        at_d.demand.unwrap(),
        (1.6_f64 / 4.0).atan().to_degrees(),
        1e-9,
    );
    assert_eq!(at_d.state, CheckState::DoesNotSatisfy);
    let at_r = find(&r3, "ângulo TR / DR em R");
    close(
        at_r.demand.unwrap(),
        (1.6_f64 / 2.0).atan().to_degrees() - (1.6_f64 / 4.0).atan().to_degrees(),
        1e-9,
    );
    assert_eq!(at_r.state, CheckState::DoesNotSatisfy);
}

/// Tirante inferior dividido: continua em linha só se o seguinte levar toda
/// a força e for tirante.
#[test]
fn ties_in_line_need_the_whole_force() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let m = model(&host);
    // Dividido em M (2; 0), montante M–T sem força: LM e MR iguais.
    let split = |right: Value| {
        plate(
            &m,
            false,
            json!([{"name":"M","position_m":[2.0,0.0]}]),
            json!([
                strut("LT", "L", "T"),
                strut("RT", "R", "T"),
                tie("LM", "L", "M", [Some(0.8), None]),
                right,
                tie("MT", "M", "T", BOTH)
            ]),
        )
    };
    let id = check(
        &host,
        "Dividido",
        "strut_tie",
        split(tie("MR", "M", "R", [None, Some(0.8)])),
    );
    let r = one(&host, LinearAnalysisOptions::default(), id);
    let k = &detail(&r).combinations[0];
    close(k.forces_n[2], COLUMN * 4.0 / (4.0 * 1.6), 1e-6);
    close(k.forces_n[3], COLUMN * 4.0 / (4.0 * 1.6), 1e-6);
    assert!(
        !r.verifications
            .iter()
            .any(|v| v.name == "ancoragem LM em M" || v.name == "ancoragem MR em M"),
        "{:#?}",
        r.verifications
    );
    assert_eq!(r.state, CheckState::Satisfies, "{:#?}", r.verifications);
    // MR declarado biela: LM não continua por um tirante.
    let id2 = check(
        &host,
        "Dividido biela",
        "strut_tie",
        split(strut("MR", "M", "R")),
    );
    let r2 = one(&host, LinearAnalysisOptions::default(), id2);
    assert_eq!(
        find(&r2, "ancoragem LM em M").state,
        CheckState::IncompleteData
    );
    // Treliça com M fora do meio e diagonais só até A e B: as componentes
    // horizontais das diagonais não se anulam, LM e MR diferem (à parte,
    // 156,25 e 468,75 kN); o maior não continua inteiro pelo menor.
    let truss = plate(
        &m,
        false,
        json!([{"name":"M","position_m":[1.5,0.0]},{"name":"A","position_m":[1.0,1.6],"bearing_width_m":0.3},
            {"name":"B","position_m":[3.0,1.6],"bearing_width_m":0.3}]),
        json!([
            strut("LA", "L", "A"),
            strut("AT", "A", "T"),
            tie("TB", "T", "B", BOTH),
            tie("BR", "B", "R", BOTH),
            tie("LM", "L", "M", [Some(0.8), None]),
            tie("MR", "M", "R", [None, Some(0.8)]),
            tie("MA", "M", "A", BOTH),
            strut("TR", "T", "R"),
            strut("MB", "M", "B")
        ]),
    );
    let id3 = check(&host, "Treliça", "strut_tie", truss);
    let r3 = one(&host, LinearAnalysisOptions::default(), id3);
    let k3 = &detail(&r3).combinations[0];
    let (lm, mr) = (k3.forces_n[4], k3.forces_n[5]);
    assert!(
        lm > 0.0 && mr > 0.0 && (lm - mr).abs() > 0.05 * lm,
        "{k3:?}"
    );
    let (larger, smaller) = if lm > mr { ("LM", "MR") } else { ("MR", "LM") };
    assert_eq!(
        find(&r3, &format!("ancoragem {larger} em M")).state,
        CheckState::IncompleteData
    );
    assert!(
        !r3.verifications
            .iter()
            .any(|v| v.name == format!("ancoragem {smaller} em M")),
        "{:#?}",
        r3.verifications
    );
}

/// Raiz de balanço (marquise): viga de 2,5 m com 10 kN/m e 30 kN de tração
/// na ponta, presa pela região da raiz a um engaste em S (0,35; 0; 0) por
/// uma barra fina. Banzos em z = 0,08 e −0,06 (braço 0,14 m), fora do
/// eixo da viga: o binário da extremidade não cai no meio dos nós. À mão:
/// V = qL, M = qL²/2; nó ET: tração horizontal (0,06·N + M)/0,14; nó EB:
/// (0,08·N − M)/0,14; tirante superior com V·a/z a mais, banzo inferior
/// igual à carga de EB, montante V/2, diagonal −V·√(a² + z²)/z e tirante
/// ST–SB V/2, que leva ao engaste a metade do cortante que chega em ST.
#[test]
fn cantilever_root_checks_the_support_and_not_only_the_bending_steel() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let big = setup(&host, 0.2, 0.2);
    let tiny = setup(&host, 0.01, 0.01);
    let (beam, e, _) = member(&host, "beam", big, at([0.5, 0.0, 0.0]), at([3.0, 0.0, 0.0]));
    let (root, s, _) = member(&host, "beam", tiny, at([0.35, 0.0, 0.0]), node(e));
    support(&host, s, [true; 6]);
    let (q, length, pull) = (10.0e3, 2.5, 30.0e3);
    put(
        &host,
        "action",
        action(
            "Marquise",
            "permanent_finish",
            "permanent",
            json!([{"member_line":{"member_id":beam,"start_m":0.0,"end_m":length,"start_n_per_m":[0.0, 0.0, -q],"end_n_per_m":[0.0, 0.0, -q]}},
                {"member_point":{"member_id":beam,"distance_m":length,"force_n":[pull, 0.0, 0.0]}}]),
        ),
    );
    let rule = put_rule(&host, "ELU", "ultimate_normal", 1.0, &[], None);
    let concrete = put(&host, "concrete", concrete_input(30.0e6));
    let (a, z) = (0.15, 0.14);
    let root_region = |anchorage: f64| {
        coefficients(json!({"concrete_id":concrete,"rule_id":rule,
            "frame":frame(0.0),"thickness_m":T,
            "outline":[[0.35,-0.1],[0.5,-0.1],[0.5,0.1],[0.35,0.1]],
            "nodes":[{"name":"ST","position_m":[0.35,0.08],"bearing_width_m":0.2,"support":{"kind":"pin"}},
                {"name":"SB","position_m":[0.35,-0.06],"bearing_width_m":0.2,"support":{"kind":"roller","direction":[1.0,0.0]}},
                {"name":"ET","position_m":[0.5,0.08],"bearing_width_m":0.1},
                {"name":"EB","position_m":[0.5,-0.06],"bearing_width_m":0.1}],
            "members":[{"name":"superior","nodes":["ST","ET"],"role":"tie","steel_area_m2":8.0e-4,"bar_diameter_m":0.016,"anchorage_m":[anchorage, 2.0]},
                {"name":"inferior","nodes":["SB","EB"],"role":"strut","width_m":0.08,"shape":"prismatic"},
                {"name":"montante","nodes":["ET","EB"],"role":"tie","steel_area_m2":1.0e-4,"bar_diameter_m":0.008,"anchorage_m":[0.15, 0.15]},
                {"name":"diagonal","nodes":["ET","SB"],"role":"strut","width_m":0.08,"shape":"bottle"},
                {"name":"apoio","nodes":["ST","SB"],"role":"tie","steel_area_m2":1.0e-4,"bar_diameter_m":0.008,"anchorage_m":[0.15, 0.15]}],
            "loads":[{"node":"ET","couple_node":"EB","source":source_end(beam, "start")},
                {"node":"ST","couple_node":"SB","source":source_support(s)}],
            "region_members":[root]}))
    };
    let (v, m) = (q * length, q * length * length / 2.0);
    let top = (0.06 * pull + m) / z;
    let bottom = (0.08 * pull - m) / z;
    let ok = check(&host, "Raiz", "strut_tie", root_region(0.6));
    let r = one(&host, LinearAnalysisOptions::default(), ok);
    assert_eq!(r.state, CheckState::Satisfies, "{:#?}", r.verifications);
    let k = &detail(&r).combinations[0];
    // Banzo superior puxado para fora do apoio, inferior empurrado.
    close(k.loads_n[2][0], top, 1e-6);
    close(k.loads_n[2][1], -v / 2.0, 1e-6);
    close(k.loads_n[3][0], bottom, 1e-6);
    close(k.loads_n[3][1], -v / 2.0, 1e-6);
    close(k.forces_n[0], top + v * a / z, 1e-6);
    close(k.forces_n[1], bottom, 1e-6);
    close(k.forces_n[2], v / 2.0, 1e-6);
    close(k.forces_n[3], -v * a.hypot(z) / z, 1e-6);
    close(k.forces_n[4], v / 2.0, 1e-6);
    // Inferior sobre a face: |F|/(0,08 × 0,3), limite da biela prismática.
    let fcd = detail(&r).basis.strengths.design_pa;
    let inferior = find(&r, "biela inferior");
    close(inferior.demand.unwrap(), -bottom / (0.08 * T), 1e-6);
    close(inferior.limit.unwrap(), 0.85 * fcd, 1e-12);
    // ET com dois tirantes ativos: nó CTT, fator 0,6.
    assert_eq!(k.node_kinds[2], "CTT");
    close(
        find(&r, "nó ET CTT biela diagonal").limit.unwrap(),
        0.6 * fcd,
        1e-12,
    );
    // Tirante suficiente, ancoragem no apoio curta: reprovado pelo apoio.
    let short = check(&host, "Raiz curta", "strut_tie", root_region(0.4));
    let r2 = one(&host, LinearAnalysisOptions::default(), short);
    assert_eq!(r2.state, CheckState::DoesNotSatisfy);
    assert_eq!(find(&r2, "tirante superior").state, CheckState::Satisfies);
    let anchor = find(&r2, "ancoragem superior em ST");
    assert_eq!(anchor.state, CheckState::DoesNotSatisfy);
    close(
        anchor.limit.unwrap(),
        0.016 / 4.0 * ((top + v * a / z) / 8.0e-4) / 2.5e6,
        1e-6,
    );
    // Banzo superior declarado biela: tracionada, e a tração da viga em ET
    // fica sem tirante que a leve (o montante puxa para baixo).
    let mut strutted = root_region(0.6);
    strutted["members"][0] = json!({"name":"superior","nodes":["ST","ET"],"role":"strut","width_m":0.08,"shape":"prismatic"});
    let id_s = check(&host, "Raiz sem tirante", "strut_tie", strutted);
    let rs = one(&host, LinearAnalysisOptions::default(), id_s);
    assert_eq!(
        find(&rs, "biela superior").state,
        CheckState::DoesNotSatisfy
    );
    let pulled = rs
        .verifications
        .iter()
        .find(|x| x.name.starts_with("nó ET") && x.name.ends_with("apoio"))
        .unwrap_or_else(|| panic!("{:#?}", rs.verifications));
    assert_eq!(pulled.state, CheckState::DoesNotSatisfy);
    // Sem o binário, a extremidade (entre os banzos) não coincide com ET.
    let mut single = root_region(0.6);
    single["loads"][0]["couple_node"] = Value::Null;
    let bad = check(&host, "Raiz sem binário", "strut_tie", single);
    assert_eq!(
        one(&host, LinearAnalysisOptions::default(), bad).state,
        CheckState::IncompleteData
    );
    // Nó na própria extremidade sem binário: o momento da raiz não passa
    // por um nó articulado, fora do domínio.
    let mut hinge = root_region(0.6);
    hinge["nodes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"EM","position_m":[0.5, 0.0],"bearing_width_m":0.1}));
    hinge["members"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"EM","nodes":["EM","ET"],"role":"tie","steel_area_m2":1.0e-4,"bar_diameter_m":0.008,"anchorage_m":[0.15, 0.15]}));
    hinge["loads"][0] = json!({"node":"EM","source":source_end(beam, "start")});
    let hinged = check(&host, "Raiz articulada", "strut_tie", hinge);
    let rh = one(&host, LinearAnalysisOptions::default(), hinged);
    assert_eq!(rh.state, CheckState::OutOfDomain);
    assert!(note(&rh).contains("momento"), "{:?}", rh.verifications);
    // Tirante superior sem ancoragem em ET, onde só chega o montante
    // (perpendicular): não há continuação em linha.
    let mut loose = root_region(0.6);
    loose["members"][0]["anchorage_m"] = json!([0.6, null]);
    let id_loose = check(&host, "Raiz solta", "strut_tie", loose);
    assert_eq!(
        find(
            &one(&host, LinearAnalysisOptions::default(), id_loose),
            "ancoragem superior em ET"
        )
        .state,
        CheckState::IncompleteData
    );
}

/// Quebra de escada com momento que abre o ângulo: as barras das faces
/// internas, tracionadas, se encontram no canto reentrante R e a soma das
/// duas trações puxa R para o vazio. Só a armadura de flexão não basta: a
/// barra R–O precisa ser tirante ancorado; como biela, sai tracionada e
/// reprova.
#[test]
fn stair_knee_needs_a_tie_at_the_reentrant_corner() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let big = setup(&host, 0.15, 0.15);
    let tiny = setup(&host, 0.03, 0.03);
    // Lance horizontal engastado em (−2,35; 0; 0) até A (−0,35; 0; 0); a
    // região vai de A por K (0; 0; 0) até B (0; 0; −0,35); lance vertical de
    // B até (0; 0; −2,35), com força horizontal na ponta.
    let (flight, fixed, a) = member(
        &host,
        "beam",
        big,
        at([-2.35, 0.0, 0.0]),
        at([-0.35, 0.0, 0.0]),
    );
    support(&host, fixed, [true; 6]);
    let (ak, _, k) = member(&host, "beam", tiny, node(a), at([0.0, 0.0, 0.0]));
    let (kb, _, b) = member(&host, "beam", tiny, node(k), at([0.0, 0.0, -0.35]));
    let (landing, _, _) = member(&host, "beam", big, node(b), at([0.0, 0.0, -2.35]));
    put(
        &host,
        "action",
        action(
            "Empuxo",
            "permanent_finish",
            "permanent",
            json!([{"member_point":{"member_id":landing,"distance_m":2.0,"force_n":[20.0e3, 0.0, 0.0]}}]),
        ),
    );
    let rule = put_rule(&host, "ELU", "ultimate_normal", 1.0, &[], None);
    let concrete = put(&host, "concrete", concrete_input(30.0e6));
    let knee = |ro: Value| {
        let t = |name: &str, p: &str, q: &str| json!({"name":name,"nodes":[p,q],"role":"tie","steel_area_m2":8.0e-4,"bar_diameter_m":0.0125,"anchorage_m":[1.0, 1.0]});
        let s = |name: &str, p: &str, q: &str| json!({"name":name,"nodes":[p,q],"role":"strut","width_m":0.06,"shape":"bottle"});
        coefficients(
            json!({"concrete_id":concrete,"rule_id":rule,"frame":frame(0.0),"thickness_m":T,
            "outline":[[-0.35,-0.15],[-0.15,-0.15],[-0.15,-0.35],[0.15,-0.35],[0.15,0.15],[-0.35,0.15]],
            "nodes":[{"name":"At","position_m":[-0.35,0.12],"bearing_width_m":0.1,"support":{"kind":"pin"}},
                {"name":"Ab","position_m":[-0.35,-0.12],"bearing_width_m":0.1},
                {"name":"Bl","position_m":[-0.12,-0.35],"bearing_width_m":0.1},
                {"name":"Br","position_m":[0.12,-0.35],"bearing_width_m":0.1,"support":{"kind":"roller","direction":[1.0,0.0]}},
                {"name":"R","position_m":[-0.12,-0.12]},
                {"name":"O","position_m":[0.12,0.12]}],
            "members":[t("AtAb","At","Ab"), s("AtO","At","O"), t("AtR","At","R"), t("AbR","Ab","R"), ro,
                t("RBl","R","Bl"), t("BrR","Br","R"), s("BlBr","Bl","Br"), s("BrO","Br","O")],
            "loads":[{"node":"At","couple_node":"Ab","source":source_end(flight, "end")},
                {"node":"Bl","couple_node":"Br","source":source_end(landing, "start")}],
            "region_members":[ak, kb]}),
        )
    };
    // Barra R–O declarada biela: sai tracionada.
    let naive = check(
        &host,
        "Quebra ingênua",
        "strut_tie",
        knee(json!({"name":"RO","nodes":["R","O"],"role":"strut","width_m":0.06,"shape":"bottle"})),
    );
    let rn = one(&host, LinearAnalysisOptions::default(), naive);
    let kn = &detail(&rn).combinations[0];
    assert_eq!(
        rn.state,
        CheckState::DoesNotSatisfy,
        "{:#?}",
        rn.verifications
    );
    let ro = find(&rn, "biela RO");
    assert_eq!(ro.state, CheckState::DoesNotSatisfy);
    assert!(kn.forces_n[4] > 0.0, "{kn:?}");
    // As barras de flexão das faces internas bastam sozinhas.
    assert_eq!(find(&rn, "tirante AbR").state, CheckState::Satisfies);
    assert_eq!(find(&rn, "tirante RBl").state, CheckState::Satisfies);
    // Com R–O tirante ancorado, a quebra passa; em R, as três trações se
    // equilibram (R não tem carga).
    let good = check(
        &host,
        "Quebra com tirante",
        "strut_tie",
        knee(
            json!({"name":"RO","nodes":["R","O"],"role":"tie","steel_area_m2":1.0e-3,"bar_diameter_m":0.0125,"anchorage_m":[0.5, 0.5]}),
        ),
    );
    let rg = one(&host, LinearAnalysisOptions::default(), good);
    let failing: Vec<_> = rg
        .verifications
        .iter()
        .filter(|v| v.state != CheckState::Satisfies)
        .collect();
    assert_eq!(rg.state, CheckState::Satisfies, "{failing:#?}");
    let kg = &detail(&rg).combinations[0];
    // Em R, que não tem carga, a soma das forças das barras é nula.
    let nodes = [
        ("At", [-0.35, 0.12]),
        ("Ab", [-0.35, -0.12]),
        ("Bl", [-0.12, -0.35]),
        ("Br", [0.12, -0.35]),
        ("R", [-0.12, -0.12]),
        ("O", [0.12, 0.12]),
    ];
    let at = |n: &str| nodes.iter().find(|x| x.0 == n).unwrap().1;
    let pairs = [
        ("At", "Ab"),
        ("At", "O"),
        ("At", "R"),
        ("Ab", "R"),
        ("R", "O"),
        ("R", "Bl"),
        ("Br", "R"),
        ("Bl", "Br"),
        ("Br", "O"),
    ];
    let mut sum = [0.0_f64; 2];
    for (k, (p, q)) in pairs.iter().enumerate() {
        if *p == "R" || *q == "R" {
            let other = at(if *p == "R" { q } else { p });
            let d: [f64; 2] = [other[0] + 0.12, other[1] + 0.12];
            let l = d[0].hypot(d[1]);
            for (i, s) in sum.iter_mut().enumerate() {
                *s += kg.forces_n[k] * d[i] / l;
            }
        }
    }
    let [ab_r, ro, r_bl] = [kg.forces_n[3], kg.forces_n[4], kg.forces_n[5]];
    assert!(
        sum[0].abs() < 1e-6 * ro && sum[1].abs() < 1e-6 * ro,
        "{sum:?}"
    );
    // As duas trações das faces internas puxam R para o vazio; R–O leva a
    // resultante delas.
    assert!(ro > 0.0);
    assert!(ab_r > 0.0 && r_bl > 0.0);
}
