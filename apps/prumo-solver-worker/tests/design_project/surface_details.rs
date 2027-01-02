//! PRU-053: detalhamento por barras reais de lajes, paredes e escadas.
//! Referências à mão, sem o motor:
//! - tantas linhas quantas cabem na largura da região com o espaçamento,
//!   centradas nela; recortadas pelo contorno (menos o cobrimento de 0,02 m
//!   medido perpendicularmente à borda), pelas aberturas (idem) e pela
//!   região (sem cobrimento); nas arestas comuns com outra superfície a
//!   barra chega à aresta;
//! - lb = φ/4·fyd/fbd com fyd = 400 MPa e fbd = 2,5 MPa: 0,4 m (φ10) e
//!   0,48 m (φ12);
//! - momento resistente de 1 m de laje por equilíbrio com parábola-retângulo
//!   (`hand_moment`), com a área das barras que atravessam o corte, cada uma
//!   pela fração desenvolvida.
use super::checks::{check, concrete_input, hand_moment, put_rule, run_checks};
use super::slabs::{Floor, floor, mesh, punching, slab};
use super::*;
use prumo_domain::checks::{BarDirection, SurfaceFace};
use prumo_domain::dependencies::ResultState;
use prumo_mechanics::verification::{CheckState, Verification};
use std::f64::consts::PI;

const DENSITY: f64 = 7850.0;

fn a(d: f64) -> f64 {
    PI * d * d / 4.0
}

fn lb(d: f64) -> f64 {
    d / 4.0 * 400.0e6 / 2.5e6
}

fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> Value {
    json!([[x0, y0], [x1, y0], [x1, y1], [x0, y1]])
}

#[allow(clippy::too_many_arguments)]
fn set(
    name: &str,
    surface: usize,
    face: &str,
    direction: &str,
    diameter: f64,
    spacing: f64,
    region: Value,
    role: Value,
) -> Value {
    json!({"name":name,"surface":surface,"face":face,"direction":direction,"diameter_m":diameter,"spacing_m":spacing,
        "region_m":region,"role":role})
}

fn main() -> Value {
    json!({"kind":"main"})
}

fn trimmer(opening: usize) -> Value {
    json!({"kind":"opening","opening":opening})
}

fn surface(id: Uuid, strips: Value) -> Value {
    json!({"surface_id":id,"reinforcement_angle_deg":0.0,"outer_direction":"x","strips":strips})
}

fn input(
    concrete: Uuid,
    rule: Uuid,
    surfaces: Value,
    sets: Value,
    studs: Value,
    label: f64,
) -> Value {
    json!({"concrete_id":concrete,"rule_id":rule,"surfaces":surfaces,"bar_sets":sets,"punching_sets":studs,
        "bond_strength_pa":c(2.5e6),"maximum_spacing_m":c(0.2),"minimum_steel_ratio":c(0.0015),"opening_reach_m":c(0.3),
        "steel_density_kg_m3":c(DENSITY),"label_height_m":c(label),"maximum_neutral_axis":c(0.45),
        "punching_first_row_m":c(0.1)})
}

fn report(r: &CheckResult) -> &SurfaceDetailingDetail {
    match &r.detail {
        Some(CheckDetail::SurfaceDetailing(d)) => d,
        other => panic!("{other:?} {:#?}", r.verifications),
    }
}

fn at_element<'a>(r: &'a CheckResult, name: &str, element: &str) -> &'a Verification {
    r.verifications
        .iter()
        .find(|v| v.name == name && v.element == element)
        .unwrap_or_else(|| panic!("{name} / {element}: {:#?}", r.verifications))
}

fn openings(host: &ProjectService, f: &Floor, ring: [f64; 4]) {
    let [x0, y0, x1, y1] = ring;
    edit(
        host,
        json!({"edit":"edit_surfaces","command":{"action":"set_openings","object_id":f.surface,"openings":[{"name":"Shaft","outline":[
            {"x_m":x0,"y_m":y0},{"x_m":x1,"y_m":y0},{"x_m":x1,"y_m":y1},{"x_m":x0,"y_m":y1}]}]}}),
    );
}

/// Barra analítica do pilar do canto (0, 0).
fn corner(host: &ProjectService, f: &Floor) -> Uuid {
    host.read()
        .unwrap()
        .model
        .analytical_members
        .iter()
        .find(|m| m.start_node_id == f.bases[0])
        .unwrap()
        .id
}

/// Verificação de punção do pilar do canto com armadura de 4 cm² por linha
/// a cada 0,08 m e perímetro armado a 0,34 m.
fn punching_check(host: &ProjectService, f: &Floor) -> Uuid {
    let studs = json!({"area_per_row_m2":4.0e-4,"radial_spacing_m":0.08,"angle_deg":90.0,"concrete_factor":c(0.75),"steel_factor":c(1.5),"maximum_stress_pa":c(300.0e6)});
    let perimeters = json!([{"name":"u1","loaded_size_m":[0.3, 0.3],"distance_m":0.34,"effective_depth_m":0.17,"steel_ratio":0.008,"reinforced":true},
        {"name":"externo","loaded_size_m":[0.3, 0.3],"distance_m":1.0,"effective_depth_m":0.17,"steel_ratio":0.008}]);
    let column = corner(host, f);
    check(
        host,
        "Punção P1",
        "punching",
        punching(f, column, "end", 1.0, 0.3, Some(studs), perimeters),
    )
}

fn studs(check_id: Uuid, per_row: usize) -> Value {
    json!([{"name":"Conectores","surface":0,"check_id":check_id,"diameter_m":0.008,"per_row":per_row,"rows":5,
        "first_row_m":0.08,"radial_spacing_m":0.08,"height_m":0.16,"angle_deg":90.0}])
}

/// Barras inferiores φ10 c/20 em x em toda a laje e reforços φ12 c/10 acima
/// e abaixo da abertura [0,6; 1,2] x [0,55; 1,15], de x = 0 a `reach`.
fn opening_sets(upper: Value, upper_role: Value) -> Value {
    json!([
        set(
            "Ix",
            0,
            "-z",
            "x",
            0.01,
            0.2,
            rect(0.0, 0.0, 4.0, 4.0),
            main()
        ),
        set("Rs", 0, "-z", "x", 0.012, 0.1, upper, upper_role),
        set(
            "Ri",
            0,
            "-z",
            "x",
            0.012,
            0.1,
            rect(0.0, 0.35, 1.8, 0.55),
            trimmer(0)
        ),
    ])
}

/// Laje com abertura junto ao pilar do canto e punção armada nele.
#[test]
fn opening_beside_a_column_and_punching_are_tied_to_their_checks() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let f = floor(&host, false);
    openings(&host, &f, [0.6, 0.55, 1.2, 1.15]);
    let shear = punching_check(&host, &f);
    let surfaces = json!([surface(f.surface, json!([]))]);
    let value =
        |sets: Value, studs: Value| input(f.concrete, f.rule, surfaces.clone(), sets, studs, 0.05);
    let good = check(
        &host,
        "Detalhe",
        "surface_detailing",
        value(
            opening_sets(rect(0.0, 1.15, 1.8, 1.35), trimmer(0)),
            studs(shear, 8),
        ),
    );
    let short = check(
        &host,
        "Reforço curto",
        "surface_detailing",
        value(
            opening_sets(rect(0.3, 1.15, 1.5, 1.35), trimmer(0)),
            studs(shear, 8),
        ),
    );
    let far = check(
        &host,
        "Reforço longe",
        "surface_detailing",
        value(
            opening_sets(rect(0.0, 1.6, 1.8, 1.8), trimmer(0)),
            studs(shear, 8),
        ),
    );
    let missing = check(
        &host,
        "Abertura inexistente",
        "surface_detailing",
        value(
            opening_sets(rect(0.0, 1.15, 1.8, 1.35), trimmer(5)),
            studs(shear, 7),
        ),
    );
    let bare = check(
        &host,
        "Sem punção",
        "surface_detailing",
        value(
            opening_sets(rect(0.0, 1.15, 1.8, 1.35), trimmer(0)),
            json!([]),
        ),
    );
    let wrong = check(
        &host,
        "Punção errada",
        "surface_detailing",
        value(
            opening_sets(rect(0.0, 1.15, 1.8, 1.35), trimmer(0)),
            studs(f.rule, 8),
        ),
    );
    let results = run_checks(&host, mesh(1), &[good, short, far, missing, bare, wrong]);
    let r = &results[0];
    let d = report(r);
    // 20 linhas de Ix em y = 0,1 ... 3,9; as de 0,7, 0,9 e 1,1 atravessam a
    // abertura e viram [0,02; 0,58] e [1,22; 3,98].
    let ix: Vec<&SurfaceBar> = d.bars.iter().filter(|b| b.set == "Ix").collect();
    assert_eq!(ix.len(), 17 + 2 * 3);
    let cut: Vec<&&SurfaceBar> = ix
        .iter()
        .filter(|b| (b.start_m[1] - 0.9).abs() < 1e-9)
        .collect();
    assert_eq!(cut.len(), 2);
    close(cut[0].start_m[0], 0.02, 1e-9);
    close(cut[0].end_m[0], 0.58, 1e-9);
    close(cut[1].start_m[0], 1.22, 1e-9);
    close(cut[1].end_m[0], 3.98, 1e-9);
    // Reforços: y = 1,2 e 1,3 (acima), 0,4 e 0,5 (abaixo), de 0,02 a 1,8.
    let rs: Vec<&SurfaceBar> = d.bars.iter().filter(|b| b.set == "Rs").collect();
    assert_eq!(rs.len(), 2);
    close(rs[0].start_m[1], 1.2, 1e-9);
    close(rs[0].length_m, 1.78, 1e-9);
    // Relatório de impacto: três barras interrompidas, quatro φ12 repõem.
    let impact = &d.openings[0];
    assert_eq!(impact.opening, "Shaft");
    assert_eq!(impact.interrupted.len(), 3);
    assert_eq!(impact.interrupted[0].pieces.len(), 2);
    close(impact.interrupted_area_m2, 3.0 * a(0.01), 1e-12);
    close(impact.replaced_area_m2, 4.0 * a(0.012), 1e-12);
    let element = "Laje L1 / Shaft face -z x";
    let replace = at_element(r, "reposição na abertura", element);
    assert_eq!(replace.state, CheckState::Satisfies);
    let anchor = at_element(r, "ancoragem do reforço", "Rs");
    close(anchor.demand.unwrap(), 0.6 - 0.02, 1e-9);
    close(anchor.limit.unwrap(), lb(0.012), 1e-12);
    assert_eq!(anchor.state, CheckState::Satisfies);
    // Punção: 8 φ8 por linha contra 4 cm², 0,08 m, alcance 0,4 m contra 0,34.
    let row = at_element(r, "punção: área por linha", "Conectores");
    close(row.demand.unwrap(), 8.0 * a(0.008), 1e-12);
    assert_eq!(row.state, CheckState::Satisfies);
    assert_eq!(
        at_element(r, "punção: espaçamento radial", "Conectores").state,
        CheckState::Satisfies
    );
    close(
        at_element(r, "punção: alcance", "Conectores")
            .demand
            .unwrap(),
        0.4,
        1e-12,
    );
    for name in ["punção: altura", "punção: primeira linha", "punção: ângulo"] {
        assert_eq!(
            at_element(r, name, "Conectores").state,
            CheckState::Satisfies,
            "{name}"
        );
    }
    // Conectores em volta do pilar do canto (centro na origem, 0,3 x 0,3):
    // cada linha à distância dela da face, dentro da laje, a um cobrimento
    // das bordas e fora da abertura.
    let p = &d.punching[0];
    assert_eq!(p.column_m, [0.0, 0.0]);
    assert_eq!(p.studs_m.len(), 40);
    for (k, q) in p.studs_m.iter().enumerate() {
        let row = (k / 8) as f64;
        let (dx, dy) = (q[0].abs() - 0.15, q[1].abs() - 0.15);
        let gap = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0);
        close(gap, 0.08 + 0.08 * row, 1e-9);
        assert!(q[0] >= 0.02 - 1e-9 && q[1] >= 0.02 - 1e-9, "{q:?}");
        assert!(!(q[0] > 0.6 && q[0] < 1.2 && q[1] > 0.55 && q[1] < 1.15));
    }
    assert!(d.drawings[0].svg.contains("<circle"));
    // Quantidades: soma das marcas igual à soma à mão das barras geradas.
    let length10 = 17.0 * 3.96 + 3.0 * (0.56 + 2.76);
    let length12 = 4.0 * 1.78;
    let studs_mass = 40.0 * 0.16 * a(0.008) * DENSITY;
    let hand = (length10 * a(0.01) + length12 * a(0.012)) * DENSITY + studs_mass;
    let marks: f64 = d.marks.iter().map(|m| m.mass_kg).sum();
    let bars: f64 = d.bars.iter().map(|b| b.mass_kg).sum::<f64>()
        + d.punching.iter().map(|p| p.mass_kg).sum::<f64>();
    close(marks, hand, 1e-9);
    close(bars, hand, 1e-9);
    close(d.total_mass_kg, hand, 1e-9);
    assert_eq!(d.marks.len(), 5);
    assert_eq!(d.punching[0].quantity, 40);
    // Desenho da camada com os rótulos legíveis.
    let layer = &d.drawings[0];
    assert!(layer.svg.contains("N1,N2,N3 Ix φ10 c/20"), "{}", layer.svg);
    assert!(layer.svg.contains("<line"));
    assert_eq!(
        at_element(r, "legibilidade", "Laje L1 face -z x").state,
        CheckState::Satisfies
    );
    // Sem faixa declarada a flexão não é dada como verificada.
    assert_eq!(
        at_element(r, "flexão", "Laje L1").state,
        CheckState::IncompleteData
    );
    // Reforço curto: 0,3 m além da abertura contra 0,48 m; as barras não
    // contam e as de baixo (2 φ12) não repõem 3 φ10.
    let r = &results[1];
    let anchor = at_element(r, "ancoragem do reforço", "Rs");
    close(anchor.demand.unwrap(), 0.3, 1e-9);
    assert_eq!(anchor.state, CheckState::DoesNotSatisfy);
    let replace = at_element(r, "reposição na abertura", element);
    close(replace.demand.unwrap(), 2.0 * a(0.012), 1e-12);
    close(replace.limit.unwrap(), 3.0 * a(0.01), 1e-12);
    assert_eq!(replace.state, CheckState::DoesNotSatisfy);
    // Reforço longe: linhas a 0,5 e 0,6 m da abertura, alcance 0,3 m.
    let r = &results[2];
    let away = at_element(r, "reforço", "Rs");
    assert_eq!(away.state, CheckState::DoesNotSatisfy);
    assert!(
        away.note.as_deref().unwrap().contains("ao lado"),
        "{away:?}"
    );
    assert_eq!(
        at_element(r, "reposição na abertura", element).state,
        CheckState::DoesNotSatisfy
    );
    // Reforço de abertura inexistente; 7 φ8 por linha não bastam.
    let r = &results[3];
    let lost = at_element(r, "reforço", "Rs");
    assert_eq!(lost.state, CheckState::DoesNotSatisfy);
    assert!(lost.note.as_deref().unwrap().contains("abertura 5"));
    assert_eq!(
        at_element(r, "punção: área por linha", "Conectores").state,
        CheckState::DoesNotSatisfy
    );
    // Punção armada sem conjunto detalhado: dados incompletos.
    let r = &results[4];
    assert_eq!(
        at_element(r, "punção", "Punção P1").state,
        CheckState::IncompleteData
    );
    assert!(r.state >= CheckState::IncompleteData);
    // Conjunto de punção apontando para algo que não é punção.
    let r = &results[5];
    let link = at_element(r, "punção", "Conectores");
    assert_eq!(link.state, CheckState::IncompleteData);
    assert!(
        link.note.as_deref().unwrap().contains("não existe"),
        "{link:?}"
    );
}

/// Abertura maior: outras barras interrompidas, outro relatório de impacto,
/// e o resultado anterior fica desatualizado.
#[test]
fn changing_the_opening_updates_bars_and_impact_report() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let f = floor(&host, false);
    openings(&host, &f, [0.6, 0.55, 1.2, 1.15]);
    let shear = punching_check(&host, &f);
    let value = input(
        f.concrete,
        f.rule,
        json!([surface(f.surface, json!([]))]),
        opening_sets(rect(0.0, 1.15, 1.8, 1.35), trimmer(0)),
        studs(shear, 8),
        0.05,
    );
    let id = check(&host, "Detalhe", "surface_detailing", value);
    let run = |host: &ProjectService| {
        design(
            host,
            DesignRequest::Checks(Box::new(CheckOptions {
                base: mesh(1),
                check_ids: vec![id],
            })),
        )
    };
    let outcome = |report: &DesignReport| match &report.outcome {
        Some(DesignOutcome::Checks(o)) => o.checks[0].clone(),
        other => panic!("{other:?}"),
    };
    let first = run(&host);
    let before = outcome(&first);
    assert_eq!(report(&before).openings[0].interrupted.len(), 3);
    // Abertura até y = 1,55: linhas de 0,7 a 1,5 interrompidas; o reforço de
    // cima passa a cair dentro da faixa da abertura.
    openings(&host, &f, [0.6, 0.55, 1.2, 1.55]);
    let state = host
        .read()
        .unwrap()
        .dependencies
        .results
        .iter()
        .find(|t| Some(t.id) == first.record_id)
        .unwrap()
        .state;
    assert_eq!(state, ResultState::Stale);
    let after = outcome(&run(&host));
    let d = report(&after);
    let impact = &d.openings[0];
    let offsets: Vec<f64> = impact.interrupted.iter().map(|b| b.offset_m).collect();
    assert_eq!(offsets.len(), 5);
    for (o, hand) in offsets.iter().zip([0.7, 0.9, 1.1, 1.3, 1.5]) {
        close(*o, hand, 1e-9);
    }
    close(impact.interrupted_area_m2, 5.0 * a(0.01), 1e-12);
    close(impact.replaced_area_m2, 2.0 * a(0.012), 1e-12);
    assert_eq!(
        at_element(&after, "reforço", "Rs").state,
        CheckState::DoesNotSatisfy
    );
    assert_eq!(
        at_element(&after, "reposição na abertura", "Laje L1 / Shaft face -z x").state,
        CheckState::DoesNotSatisfy
    );
    // As linhas de Rs (1,2 e 1,3) são cortadas pela abertura nova.
    assert_eq!(d.bars.iter().filter(|b| b.set == "Rs").count(), 4);
}

/// Faixa no meio do vão: momento médio contra as barras que atravessam o
/// corte, cada uma pela fração desenvolvida.
#[test]
fn strip_moment_is_compared_with_the_developed_bars() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let f = floor(&host, false);
    let strips = json!([{"name":"meio","start_m":[2.0, 0.0],"end_m":[2.0, 4.0]}]);
    let value = |region: Value| {
        input(
            f.concrete,
            f.rule,
            json!([surface(f.surface, strips.clone())]),
            json!([set("Ix", 0, "-z", "x", 0.01, 0.1, region, main())]),
            json!([]),
            0.05,
        )
    };
    let full = check(
        &host,
        "Inteira",
        "surface_detailing",
        value(rect(0.0, 0.0, 4.0, 4.0)),
    );
    let short = check(
        &host,
        "Curta",
        "surface_detailing",
        value(rect(0.0, 0.0, 2.05, 4.0)),
    );
    let none = check(
        &host,
        "Sem barra",
        "surface_detailing",
        value(rect(0.0, 0.0, 1.9, 4.0)),
    );
    let plain = check(
        &host,
        "Laje",
        "concrete_slab",
        slab(&f, strips.clone(), Some((0.01, 0.1))),
    );
    let results = run_checks(&host, mesh(1), &[full, short, none, plain]);
    let element = "Laje L1 / meio";
    // 40 barras de [0,02; 3,98] em 4 m: todas inteiramente ancoradas no
    // corte; altura útil 0,2 − 0,02 − 0,005.
    let steel = 40.0 * a(0.01) / 4.0;
    let depth = 0.2 - 0.02 - 0.005;
    let v = at_element(&results[0], "flexão x face -z", element);
    close(
        v.limit.unwrap(),
        hand_moment(1.0, depth, 0.02, steel, 0.0),
        2e-3,
    );
    assert_eq!(v.state, CheckState::Satisfies);
    // A média é a mesma da verificação de laje (PRU-046).
    let Some(CheckDetail::Slab(s)) = &results[3].detail else {
        panic!("{:#?}", results[3].verifications);
    };
    let mean = s.strips[0]
        .faces
        .iter()
        .find(|x| x.face == "-z")
        .unwrap()
        .mean_nm_per_m;
    close(v.demand.unwrap(), mean, 1e-12);
    // Barras até x = 2,05: 0,05 m além do corte, fração 0,05/0,4.
    let w = at_element(&results[1], "flexão x face -z", element);
    close(
        w.limit.unwrap(),
        hand_moment(1.0, depth, 0.02, steel * 0.05 / lb(0.01), 0.0),
        2e-3,
    );
    assert!(w.limit.unwrap() < v.limit.unwrap() / 5.0);
    // Nenhuma barra atravessa o corte: reprova.
    let z = at_element(&results[2], "flexão x face -z", element);
    assert_eq!(z.state, CheckState::DoesNotSatisfy);
    assert!(z.note.as_deref().unwrap().contains("nenhuma barra"));
    // O corte termina nas bordas livres y = 0 e y = 4: sem a largura da
    // faixa de borda, dados incompletos, como na verificação de laje; x/d
    // com o coeficiente declarado; a laje só com a camada -z x pede as
    // outras três.
    let r = &results[0];
    assert_eq!(
        at_element(r, "faixa de borda x face -z", element).state,
        CheckState::IncompleteData
    );
    let ratio = at_element(r, "x/d x face -z", element);
    assert_eq!(ratio.limit, Some(0.45));
    assert!(ratio.demand.unwrap() > 0.0 && ratio.demand.unwrap() < 0.45);
    for layer in ["face +z x", "face +z y", "face -z y"] {
        assert_eq!(
            at_element(r, "armadura principal", &format!("Laje L1 {layer}")).state,
            CheckState::IncompleteData
        );
    }
    assert!(
        r.verifications
            .iter()
            .all(|v| v.name != "armadura principal" || v.element != "Laje L1 face -z x")
    );
    assert_ne!(r.state, CheckState::Satisfies);
}

/// Quatro camadas principais (x externa em cada face).
fn layers(inner: f64) -> Value {
    json!([
        set(
            "Ix",
            0,
            "-z",
            "x",
            0.01,
            0.1,
            rect(0.0, 0.0, 4.0, 4.0),
            main()
        ),
        set(
            "Iy",
            0,
            "-z",
            "y",
            inner,
            0.1,
            rect(0.0, 0.0, 4.0, 4.0),
            main()
        ),
        set(
            "Sx",
            0,
            "+z",
            "x",
            0.01,
            0.1,
            rect(0.0, 0.0, 4.0, 4.0),
            main()
        ),
        set(
            "Sy",
            0,
            "+z",
            "y",
            inner,
            0.1,
            rect(0.0, 0.0, 4.0, 4.0),
            main()
        ),
    ])
}

/// Faixa de borda declarada: a média do momento nela (a mesma da
/// verificação de laje) contra as barras que atravessam esse trecho.
#[test]
fn the_edge_band_is_compared_with_the_bars_that_cross_it() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let f = floor(&host, false);
    let strips = json!([{"name":"meio","start_m":[2.0, 0.0],"end_m":[2.0, 4.0],"edge_band_m":0.5}]);
    let value = input(
        f.concrete,
        f.rule,
        json!([surface(f.surface, strips.clone())]),
        layers(0.008),
        json!([]),
        0.05,
    );
    let detail = check(&host, "Borda", "surface_detailing", value);
    let plain = check(
        &host,
        "Laje",
        "concrete_slab",
        slab(&f, strips, Some((0.01, 0.1))),
    );
    let results = run_checks(&host, mesh(1), &[detail, plain]);
    let r = &results[0];
    let Some(CheckDetail::Slab(s)) = &results[1].detail else {
        panic!("{:#?}", results[1].verifications);
    };
    let band = s.strips[0]
        .edge_bands
        .iter()
        .find(|b| b.end == "inicio" && b.face == "-z")
        .unwrap();
    let element = "Laje L1 / meio (faixa de borda, inicio)";
    let v = at_element(r, "flexão x face -z", element);
    close(v.demand.unwrap(), band.mean_nm_per_m, 1e-12);
    // Linhas em y = 0,05 ... 0,45: cinco φ10 em 0,5 m.
    let steel = 5.0 * a(0.01) / 0.5;
    close(
        v.limit.unwrap(),
        hand_moment(1.0, 0.2 - 0.02 - 0.005, 0.02, steel, 0.0),
        2e-3,
    );
    let part = report(r)
        .flexure
        .iter()
        .find(|x| x.part == "faixa de borda (inicio)" && x.face == SurfaceFace::Negative)
        .unwrap();
    close(part.provided_m2_per_m, steel, 1e-12);
    close(part.width_m, 0.5, 1e-12);
    assert!(at_element(r, "x/d x face -z", element).demand.unwrap() > 0.0);
    assert!(
        r.verifications
            .iter()
            .all(|v| v.name != "faixa de borda x face -z" && v.name != "armadura principal")
    );
}

/// Camada interna em y (altura útil menos a bitola da externa) e face +z
/// com a carga invertida.
#[test]
fn inner_layer_and_top_face_use_their_own_depth() {
    let strips = json!([
        {"name":"meio","start_m":[2.0, 0.0],"end_m":[2.0, 4.0],"edge_band_m":0.5},
        {"name":"transversal","start_m":[0.0, 2.0],"end_m":[4.0, 2.0],"edge_band_m":0.5}
    ]);
    let run = |upward: bool| {
        let directory = tempfile::tempdir().unwrap();
        let host = service(&directory);
        let f = floor(&host, false);
        if upward {
            put(
                &host,
                "action",
                action(
                    "Sucção",
                    "permanent_finish",
                    "permanent",
                    json!([{"area":{"surface_id":f.surface,"pressure_pa":10_000.0,"direction":[0.0,0.0,1.0]}}]),
                ),
            );
        }
        let value = input(
            f.concrete,
            f.rule,
            json!([surface(f.surface, strips.clone())]),
            layers(0.008),
            json!([]),
            0.05,
        );
        let id = check(&host, "Camadas", "surface_detailing", value);
        let plain = check(
            &host,
            "Laje",
            "concrete_slab",
            slab(&f, strips.clone(), Some((0.01, 0.1))),
        );
        run_checks(&host, mesh(1), &[id, plain])
    };
    let down = run(false);
    let r = &down[0];
    let flexure = |r: &CheckResult, strip: &str, face: SurfaceFace| {
        report(r)
            .flexure
            .iter()
            .find(|x| x.strip == strip && x.part == "corte" && x.face == face)
            .unwrap()
            .clone()
    };
    // Barras y internas: 0,2 − 0,02 − 0,01 (φ10 externa) − 0,004.
    let y = flexure(r, "transversal", SurfaceFace::Negative);
    assert_eq!(y.direction, BarDirection::Y);
    close(y.effective_depth_m, 0.166, 1e-12);
    close(y.provided_m2_per_m, 40.0 * a(0.008) / 4.0, 1e-12);
    let v = at_element(r, "flexão y face -z", "Laje L1 / transversal");
    close(
        v.limit.unwrap(),
        hand_moment(1.0, 0.166, 0.02, 40.0 * a(0.008) / 4.0, 0.0),
        2e-3,
    );
    let Some(CheckDetail::Slab(s)) = &down[1].detail else {
        panic!("{:#?}", down[1].verifications);
    };
    let mean = s.strips[1]
        .faces
        .iter()
        .find(|x| x.face == "-z")
        .unwrap()
        .mean_nm_per_m;
    close(v.demand.unwrap(), mean, 1e-12);
    let x = flexure(r, "meio", SurfaceFace::Negative);
    close(x.effective_depth_m, 0.175, 1e-12);
    // Carga invertida: a face +z recebe o momento que a -z recebia.
    let up = run(true);
    let top = at_element(&up[0], "flexão x face +z", "Laje L1 / meio");
    close(top.demand.unwrap(), x.mean_nm_per_m, 1e-9);
    let t = flexure(&up[0], "meio", SurfaceFace::Positive);
    assert_eq!(t.direction, BarDirection::X);
    close(t.effective_depth_m, 0.175, 1e-12);
    close(
        top.limit.unwrap(),
        hand_moment(1.0, 0.175, 0.02, 40.0 * a(0.01) / 4.0, 0.0),
        2e-3,
    );
}

fn panel(
    name: &str,
    material: Uuid,
    kind: &str,
    origin: [f64; 3],
    u: [f64; 3],
    v: [f64; 3],
    size: [f64; 2],
) -> Value {
    json!({"name":name,"role":"analytical_source","material_id":material,
        "frame":{"origin_m":origin,"u":u,"v":v},"kind":{"kind":kind},
        "outline":[{"x_m":0.0,"y_m":0.0},{"x_m":size[0],"y_m":0.0},{"x_m":size[0],"y_m":size[1]},{"x_m":0.0,"y_m":size[1]}],
        "openings":[],"thickness_m":0.15,"regions":[],"supports":[],"edge_conditions":[]})
}

/// Cria as superfícies, uma ação de área em cada e a regra; devolve as
/// superfícies, a regra e o concreto.
fn surfaces(host: &ProjectService, list: &[Value]) -> (Vec<Uuid>, Uuid, Uuid) {
    let mut ids = Vec::new();
    for s in list {
        let project = edit(
            host,
            json!({"edit":"edit_surfaces","command":{"action":"create","surface":s}}),
        );
        ids.push(
            project
                .objects
                .iter()
                .find(|o| o.name == s["name"].as_str().unwrap())
                .unwrap()
                .id,
        );
    }
    // Pressão normal a cada superfície: nunca no plano da casca.
    let loads: Vec<Value> = ids
        .iter()
        .zip(list)
        .map(|(id, s)| {
            let f =
                |k: &str| -> [f64; 3] { serde_json::from_value(s["frame"][k].clone()).unwrap() };
            let (u, v) = (f("u"), f("v"));
            let n = [
                u[1] * v[2] - u[2] * v[1],
                u[2] * v[0] - u[0] * v[2],
                u[0] * v[1] - u[1] * v[0],
            ];
            json!({"area":{"surface_id":id,"pressure_pa":1000.0,"direction":n}})
        })
        .collect();
    put(
        host,
        "action",
        action(
            "Revestimento",
            "permanent_finish",
            "permanent",
            json!(loads),
        ),
    );
    let rule = put_rule(host, "ELU", "ultimate_normal", 1.0, &[], None);
    let concrete = put(host, "concrete", concrete_input(30.0e6));
    (ids, rule, concrete)
}

/// Patamar inferior, lance (subida 0,6 em 0,8) e patamar superior.
fn stair(host: &ProjectService) -> (Vec<Uuid>, Uuid, Uuid) {
    let (material, _) = setup(host, 0.2, 0.2);
    surfaces(
        host,
        &[
            panel(
                "Patamar inferior",
                material,
                "solid_slab",
                [0.0; 3],
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [1.0, 1.2],
            ),
            panel(
                "Lance",
                material,
                "solid_slab",
                [1.0, 0.0, 0.0],
                [0.8, 0.0, 0.6],
                [0.0, 1.0, 0.0],
                [2.5, 1.2],
            ),
            panel(
                "Patamar superior",
                material,
                "solid_slab",
                [3.0, 0.0, 1.5],
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [1.0, 1.2],
            ),
        ],
    )
}

/// Núcleo: duas paredes que se encontram num canto vertical; as barras
/// horizontais da face externa de uma continuam na face externa da outra.
/// A normal de A é -y e a de B é +x: a face externa do canto é +z em A
/// (lado -y) e -z em B (lado -x).
#[test]
fn core_walls_meeting_at_a_corner_need_continuity() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let (material, _) = setup(&host, 0.2, 0.2);
    let (ids, rule, concrete) = surfaces(
        &host,
        &[
            panel(
                "Parede A",
                material,
                "panel",
                [0.0; 3],
                [1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
                [2.0, 3.0],
            ),
            panel(
                "Parede B",
                material,
                "panel",
                [0.0; 3],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
                [2.0, 3.0],
            ),
        ],
    );
    let value = |continues: bool, face: &str| {
        let mut a = set(
            "Ah",
            0,
            "+z",
            "x",
            0.01,
            0.2,
            rect(0.0, 0.0, 2.0, 3.0),
            main(),
        );
        if continues {
            a["continues"] = json!("Bh");
        }
        let b = set(
            "Bh",
            1,
            face,
            "x",
            0.01,
            0.2,
            rect(0.0, 0.0, 2.0, 3.0),
            main(),
        );
        input(
            concrete,
            rule,
            json!([surface(ids[0], json!([])), surface(ids[1], json!([]))]),
            json!([a, b]),
            json!([]),
            0.05,
        )
    };
    let with = check(&host, "Canto", "surface_detailing", value(true, "-z"));
    let without = check(
        &host,
        "Canto solto",
        "surface_detailing",
        value(false, "-z"),
    );
    let swapped = check(
        &host,
        "Canto trocado",
        "surface_detailing",
        value(true, "+z"),
    );
    let results = run_checks(&host, slender(), &[with, without, swapped]);
    let r = &results[0];
    let d = report(r);
    // 15 linhas em v = 0,1 ... 2,9; cada barra chega à aresta comum (u = 0)
    // e perde o cobrimento só na ponta livre: 1,98 m.
    let ah: Vec<&SurfaceBar> = d.bars.iter().filter(|b| b.set == "Ah").collect();
    assert_eq!(ah.len(), 15);
    close(ah[0].start_m[0] + 1.0, 1.0, 1e-12);
    close(ah[0].length_m, 1.98, 1e-9);
    let element = "Ah → Parede B";
    let position = at_element(r, "continuidade: posição", element);
    assert!(position.demand.unwrap() < 1e-9);
    assert_eq!(position.state, CheckState::Satisfies);
    let entry = at_element(r, "continuidade: entrada", element);
    close(entry.demand.unwrap(), 1.98, 1e-9);
    close(entry.limit.unwrap(), lb(0.01), 1e-12);
    assert_eq!(entry.state, CheckState::Satisfies);
    assert!(r.verifications.iter().all(|v| v.element != "Bh → Parede A"));
    assert!(
        r.verifications
            .iter()
            .all(|v| v.name != "continuidade: face")
    );
    // Face externa com face externa: uma barra dobrada de 3,96 m por linha.
    close(ah[0].cut_length_m, 3.96, 1e-9);
    assert_eq!(ah[0].bends, 1);
    assert_eq!(d.marks.len(), 1);
    assert_eq!(d.marks[0].quantity, 15);
    assert_eq!(d.marks[0].bends, 1);
    // A flexão das paredes fica com a verificação de parede.
    assert_eq!(
        at_element(r, "flexão", "Parede A").state,
        CheckState::OutOfDomain
    );
    let r = &results[1];
    let open = at_element(r, "continuidade", element);
    assert_eq!(open.state, CheckState::DoesNotSatisfy);
    assert!(open.note.as_deref().unwrap().starts_with("15 barras"));
    assert_eq!(
        at_element(r, "continuidade", "Bh → Parede A").state,
        CheckState::DoesNotSatisfy
    );
    // Face externa de A ligada à interna de B: reprova pela orientação.
    let r = &results[2];
    let face = at_element(r, "continuidade: face", element);
    assert_eq!(face.state, CheckState::DoesNotSatisfy);
    assert!(
        face.note
            .as_deref()
            .unwrap()
            .contains("face -z de 'Parede B'")
    );
    assert!(report(r).marks.iter().all(|m| m.bends == 0));
}

/// Escada plissada: patamar, lance inclinado e patamar. Na dobra de baixo
/// a face -z é a externa: a barra inferior do patamar continua dobrada na
/// inferior do lance. Na dobra de cima a face -z é a interna do canto: as
/// barras se cruzam (inferior do lance na superior do patamar e inferior
/// do patamar na superior do lance).
#[test]
fn folded_stair_bars_continue_across_the_folds() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let (ids, rule, concrete) = stair(&host);
    #[derive(Clone, Copy)]
    enum Fold {
        Crossed,
        Bent,
        Open,
    }
    let value = |fold: Fold| {
        let bars = |name: &str, surface: usize, face: &str, length: f64, next: Option<&str>| {
            let mut x = set(
                name,
                surface,
                face,
                "x",
                0.01,
                0.2,
                rect(0.0, 0.0, length, 1.2),
                main(),
            );
            if let Some(next) = next {
                x["continues"] = json!(next);
            }
            x
        };
        let upper = match fold {
            Fold::Crossed => Some("L2s"),
            Fold::Bent => Some("L2i"),
            Fold::Open => None,
        };
        input(
            concrete,
            rule,
            json!(
                ids.iter()
                    .map(|id| surface(*id, json!([])))
                    .collect::<Vec<_>>()
            ),
            json!([
                bars("L1i", 0, "-z", 1.0, Some("Fi")),
                bars("L1s", 0, "+z", 1.0, Some("Fi")),
                bars("Fi", 1, "-z", 2.5, upper),
                bars("Fs", 1, "+z", 2.5, Some("L1i")),
                bars("L2i", 2, "-z", 1.0, Some("Fs")),
                bars("L2s", 2, "+z", 1.0, None),
            ]),
            json!([]),
            0.05,
        )
    };
    let crossed = check(&host, "Escada", "surface_detailing", value(Fold::Crossed));
    let bent = check(
        &host,
        "Escada dobrada",
        "surface_detailing",
        value(Fold::Bent),
    );
    let open = check(
        &host,
        "Escada solta",
        "surface_detailing",
        value(Fold::Open),
    );
    let results = run_checks(&host, slender(), &[crossed, bent, open]);
    let r = &results[0];
    let d = report(r);
    // 6 linhas em y = 0,1 ... 1,1 por conjunto: 0,98 m nos patamares (a
    // ponta livre perde o cobrimento) e 2,5 m no lance, de dobra a dobra.
    let fi: Vec<&SurfaceBar> = d.bars.iter().filter(|b| b.set == "Fi").collect();
    assert_eq!(fi.len(), 6);
    close(fi[0].length_m, 2.5, 1e-9);
    for element in [
        "L1i → Lance",
        "L1s → Lance",
        "Fs → Patamar inferior",
        "Fi → Patamar superior",
        "L2i → Lance",
    ] {
        for name in [
            "continuidade: posição",
            "continuidade: entrada",
            "continuidade: área",
        ] {
            assert_eq!(
                at_element(r, name, element).state,
                CheckState::Satisfies,
                "{element} {name}"
            );
        }
    }
    assert!(
        r.verifications
            .iter()
            .all(|v| { !v.name.starts_with("continuidade") || v.state == CheckState::Satisfies })
    );
    // Quantidades: L1i e Fi formam uma barra dobrada de 3,48 m (N1); as
    // que se cruzam são retas: 0,98 m (L1s, L2i, L2s) e 2,5 m (Fs).
    assert_eq!(d.marks.len(), 3);
    close(d.marks[0].cut_length_m, 0.98 + 2.5, 1e-9);
    assert_eq!((d.marks[0].quantity, d.marks[0].bends), (6, 1));
    close(d.marks[1].cut_length_m, 0.98, 1e-9);
    assert_eq!((d.marks[1].quantity, d.marks[1].bends), (18, 0));
    close(d.marks[2].cut_length_m, 2.5, 1e-9);
    assert_eq!((d.marks[2].quantity, d.marks[2].bends), (6, 0));
    assert!(fi.iter().all(|b| b.mark == "N1" && b.bends == 1));
    let hand = (6.0 * 3.48 + 18.0 * 0.98 + 6.0 * 2.5) * a(0.01) * DENSITY;
    close(d.total_mass_kg, hand, 1e-9);
    close(d.bars.iter().map(|b| b.mass_kg).sum::<f64>(), hand, 1e-9);
    // Barra dobrada na face interna do canto de cima: reprova com o motivo.
    let r = &results[1];
    let corner = at_element(r, "continuidade: canto reentrante", "Fi → Patamar superior");
    assert_eq!(corner.state, CheckState::DoesNotSatisfy);
    assert!(corner.note.as_deref().unwrap().contains("interna"));
    // Sem continuidade na dobra de cima, reprova.
    let r = &results[2];
    assert_eq!(
        at_element(r, "continuidade", "Fi → Patamar superior").state,
        CheckState::DoesNotSatisfy
    );
    assert_eq!(r.state, CheckState::DoesNotSatisfy);
}

/// Rótulos de dois conjuntos vizinhos: afastados quando cabem na região,
/// reprovados quando não cabem.
#[test]
fn overlapping_labels_are_moved_or_reported() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let f = floor(&host, false);
    let value = |label: f64| {
        input(
            f.concrete,
            f.rule,
            json!([surface(f.surface, json!([]))]),
            json!([
                set(
                    "A",
                    0,
                    "-z",
                    "x",
                    0.01,
                    0.1,
                    rect(1.0, 1.0, 1.4, 1.4),
                    main()
                ),
                set(
                    "B&C",
                    0,
                    "-z",
                    "x",
                    0.01,
                    0.1,
                    rect(1.4, 1.0, 1.8, 1.4),
                    main()
                ),
                set(
                    "E",
                    0,
                    "+z",
                    "y",
                    0.0125,
                    0.125,
                    rect(2.0, 2.0, 3.0, 3.0),
                    main()
                ),
            ]),
            json!([]),
            label,
        )
    };
    let small = check(&host, "Legível", "surface_detailing", value(0.1));
    let large = check(&host, "Ilegível", "surface_detailing", value(0.3));
    let results = run_checks(&host, mesh(1), &[small, large]);
    let element = "Laje L1 face -z x";
    // Caixas de 13 e 15 caracteres (0,6 da altura cada) a 0,4 m de
    // distância: o segundo rótulo sobe 0,12 m, ainda dentro da região.
    let r = &results[0];
    let layer = report(r)
        .drawings
        .iter()
        .find(|x| x.face == SurfaceFace::Negative)
        .unwrap();
    let labels = &layer.labels;
    assert_eq!(labels[0].text, "N1 A φ10 c/10");
    close(labels[1].size_m[0], 15.0 * 0.6 * 0.1, 1e-12);
    assert!(!labels[0].moved && labels[1].moved);
    close(labels[1].position_m[1], 1.2 + 0.12, 1e-9);
    assert_eq!(
        at_element(r, "legibilidade", element).state,
        CheckState::Satisfies
    );
    assert!(
        layer.svg.contains("N1 B&amp;C φ10 c/10") && !layer.svg.contains("B&C"),
        "{}",
        layer.svg
    );
    // Bitola e espaçamento sem arredondar: φ12,5 c/12,5, com a marca.
    let top = report(r)
        .drawings
        .iter()
        .find(|x| x.face == SurfaceFace::Positive)
        .unwrap();
    assert!(
        top.labels[0].text.ends_with("E φ12,5 c/12,5"),
        "{}",
        top.labels[0].text
    );
    assert!(top.labels[0].text.starts_with('N'));
    assert!(top.svg.contains("φ12,5 c/12,5"));
    // Altura 0,3 m: nenhum afastamento cabe na região de 0,4 m.
    let r = &results[1];
    let v = at_element(r, "legibilidade", element);
    assert_eq!(v.state, CheckState::DoesNotSatisfy);
    assert!(v.note.as_deref().unwrap().contains("A e B&C"), "{v:?}");
}

/// Rótulo que cairia sobre uma abertura é afastado; o que sairia do
/// contorno sem caber na região é reprovado.
#[test]
fn labels_stay_off_openings_and_inside_the_outline() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let f = floor(&host, false);
    openings(&host, &f, [1.8, 1.9, 2.2, 2.1]);
    let value = |region: Value| {
        input(
            f.concrete,
            f.rule,
            json!([surface(f.surface, json!([]))]),
            json!([set("Meio", 0, "-z", "x", 0.01, 0.1, region, main())]),
            json!([]),
            0.1,
        )
    };
    let middle = check(
        &host,
        "Abertura",
        "surface_detailing",
        value(rect(1.0, 1.0, 3.0, 3.0)),
    );
    let edge = check(
        &host,
        "Borda",
        "surface_detailing",
        value(rect(0.0, 1.0, 0.3, 3.0)),
    );
    let results = run_checks(&host, mesh(1), &[middle, edge]);
    let element = "Laje L1 face -z x";
    // Centro (2; 2) dentro da abertura; 0,12 m abaixo ou acima a caixa
    // ainda cruza as bordas y = 1,9 e y = 2,1; a 0,24 m acima fica livre.
    let r = &results[0];
    let label = &report(r).drawings[0].labels[0];
    assert!(label.moved);
    close(label.position_m[1], 2.0 + 0.24, 1e-9);
    assert!(label.position_m[1] - label.size_m[1] / 2.0 > 2.1);
    assert_eq!(
        at_element(r, "legibilidade", element).state,
        CheckState::Satisfies
    );
    // Região de 0,3 m junto à borda x = 0: a caixa sai do contorno e não
    // há afastamento dentro da região.
    let r = &results[1];
    let v = at_element(r, "legibilidade", element);
    assert_eq!(v.state, CheckState::DoesNotSatisfy);
    assert!(
        v.note.as_deref().unwrap().contains("sai do contorno"),
        "{v:?}"
    );
}

#[test]
fn invalid_details_are_refused_when_recorded() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let f = floor(&host, false);
    let base = || {
        input(
            f.concrete,
            f.rule,
            json!([surface(f.surface, json!([]))]),
            json!([set(
                "Ix",
                0,
                "-z",
                "x",
                0.01,
                0.2,
                rect(0.0, 0.0, 4.0, 4.0),
                main()
            )]),
            json!([]),
            0.05,
        )
    };
    let refused = |value: Value| {
        basis(
            &host,
            json!({"operation":"put_check","id":Uuid::new_v4(),"check":{"name":"Recusa","kind":{"surface_detailing":value}}}),
        )
        .unwrap_err()
        .to_string()
    };
    let mut hollow = base();
    hollow["bar_sets"][0]["region_m"] =
        json!([[0.0, 0.0], [4.0, 0.0], [2.0, 1.0], [4.0, 4.0], [0.0, 4.0]]);
    assert!(refused(hollow).contains("convexa"));
    let mut nowhere = base();
    nowhere["bar_sets"][0]["surface"] = json!(3);
    assert!(refused(nowhere).contains("superfície inexistente"));
    let mut dense = base();
    dense["bar_sets"][0]["spacing_m"] = json!(0.015);
    assert!(refused(dense).contains("espaçamento"));
    let mut same = base();
    same["bar_sets"][0]["continues"] = json!("Ix");
    assert!(refused(same).contains("mesma superfície"));
    let mut ghost = base();
    ghost["bar_sets"][0]["continues"] = json!("Outro");
    assert!(refused(ghost).contains("inexistente"));
    let mut trimmer = base();
    trimmer["surfaces"][0]["strips"] =
        json!([{"name":"meio","start_m":[2.0, 0.0],"end_m":[2.0, 4.0],"opening_trimmer_m2":1e-4}]);
    assert!(refused(trimmer).contains("reforço de abertura"));
    let mut far = base();
    far["bar_sets"][0]["region_m"] = rect(0.0, 0.0, 2.0e4, 4.0);
    assert!(refused(far).contains("10 km"));
    let mut many = base();
    many["bar_sets"][0]["region_m"] = rect(0.0, 0.0, 9000.0, 9000.0);
    many["bar_sets"][0]["spacing_m"] = json!(0.1);
    assert!(refused(many).contains("linhas demais"));
    let mut tilted = base();
    tilted["punching_sets"] = json!([{"name":"C","surface":0,"check_id":f.rule,"diameter_m":0.008,"per_row":8,"rows":2,
        "first_row_m":0.08,"radial_spacing_m":0.08,"height_m":0.16,"angle_deg":120.0}]);
    assert!(refused(tilted).contains("ângulo"));
    let mut twice = base();
    let first = twice["bar_sets"][0].clone();
    twice["bar_sets"].as_array_mut().unwrap().push(first);
    assert!(refused(twice).contains("repetido"));
    let mut extra = base();
    extra["bar_sets"][0]["cover_m"] = json!(0.03);
    assert!(refused(extra).contains("cover_m"));
    let mut high = base();
    high["label_height_m"] = c(5.0);
    assert!(refused(high).contains("rótulo"));
    let mut loose = base();
    loose["maximum_neutral_axis"] = c(2.0);
    assert!(refused(loose).contains("x/d"));
    // A gravação válida passa, com faixa de borda declarada.
    let mut band = base();
    band["surfaces"][0]["strips"] =
        json!([{"name":"meio","start_m":[2.0, 0.0],"end_m":[2.0, 4.0],"edge_band_m":0.5}]);
    check(&host, "Válida", "surface_detailing", band);
}

fn continuity<'a>(r: &'a CheckResult, element: &str) -> Vec<&'a Verification> {
    r.verifications
        .iter()
        .filter(|v| v.name.starts_with("continuidade") && v.element == element)
        .collect()
}

/// Contraprova r1: dois conjuntos que declaram continuar um no outro são
/// conferidos dos dois lados; o lado fraco e curto reprova.
#[test]
fn reciprocal_continues_are_checked_from_both_sides() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let (ids, rule, concrete) = stair(&host);
    let mut l1 = set(
        "L1i",
        0,
        "-z",
        "x",
        0.012,
        0.1,
        rect(0.0, 0.0, 1.0, 1.2),
        main(),
    );
    l1["continues"] = json!("Fi");
    let mut fi = set(
        "Fi",
        1,
        "-z",
        "x",
        0.006,
        0.2,
        rect(0.0, 0.0, 0.1, 1.2),
        main(),
    );
    fi["continues"] = json!("L1i");
    let value = input(
        concrete,
        rule,
        json!(
            ids.iter()
                .take(2)
                .map(|id| surface(*id, json!([])))
                .collect::<Vec<_>>()
        ),
        json!([l1, fi]),
        json!([]),
        0.05,
    );
    let id = check(&host, "Mútua", "surface_detailing", value);
    let r = run_checks(&host, slender(), &[id]).remove(0);
    let element = "L1i → Lance";
    let area = at_element(&r, "continuidade: área", element);
    close(area.demand.unwrap(), a(0.006) / 0.2, 1e-12);
    close(area.limit.unwrap(), a(0.012) / 0.1, 1e-12);
    assert_eq!(area.state, CheckState::DoesNotSatisfy);
    let entry = at_element(&r, "continuidade: entrada", element);
    close(entry.demand.unwrap(), 0.1, 1e-9);
    close(entry.limit.unwrap(), lb(0.006), 1e-12);
    assert_eq!(entry.state, CheckState::DoesNotSatisfy);
    // Do outro lado: φ12 c/10 de 0,98 m continua φ6 c/20.
    let back = continuity(&r, "Fi → Patamar inferior");
    assert_eq!(back.len(), 3, "{back:#?}");
    assert!(back.iter().all(|v| v.state == CheckState::Satisfies));
    assert_eq!(r.state, CheckState::DoesNotSatisfy);
}

/// Contraprova r2: o vizinho declara continuar, mas suas barras (paralelas
/// à dobra) não chegam à aresta: as barras que chegam reprovam.
#[test]
fn a_neighbour_without_bars_at_the_edge_does_not_excuse_continuity() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let (ids, rule, concrete) = stair(&host);
    let l1 = set(
        "L1i",
        0,
        "-z",
        "x",
        0.012,
        0.1,
        rect(0.0, 0.0, 1.0, 1.2),
        main(),
    );
    let mut fi = set(
        "Fi",
        1,
        "-z",
        "y",
        0.006,
        0.2,
        rect(0.0, 0.0, 2.5, 1.2),
        main(),
    );
    fi["continues"] = json!("L1i");
    let value = input(
        concrete,
        rule,
        json!(
            ids.iter()
                .take(2)
                .map(|id| surface(*id, json!([])))
                .collect::<Vec<_>>()
        ),
        json!([l1, fi]),
        json!([]),
        0.05,
    );
    let id = check(&host, "Vizinho sem barras", "surface_detailing", value);
    let r = run_checks(&host, slender(), &[id]).remove(0);
    let open = at_element(&r, "continuidade", "L1i → Lance");
    assert_eq!(open.state, CheckState::DoesNotSatisfy);
    assert!(open.note.as_deref().unwrap().starts_with("12 barras"));
}

/// Contraprova r3: conjunto cuja região não toca a superfície não gera
/// barras e fica bloqueado, sem taxa mínima satisfeita.
#[test]
fn a_set_without_bars_is_blocked() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let f = floor(&host, false);
    let value = input(
        f.concrete,
        f.rule,
        json!([surface(f.surface, json!([]))]),
        json!([set(
            "Fora",
            0,
            "-z",
            "x",
            0.01,
            0.1,
            rect(10.0, 10.0, 11.0, 11.0),
            main()
        )]),
        json!([]),
        0.05,
    );
    let id = check(&host, "Fora", "surface_detailing", value);
    let r = run_checks(&host, mesh(1), &[id]).remove(0);
    assert!(report(&r).bars.is_empty());
    assert_eq!(
        at_element(&r, "barras", "Fora").state,
        CheckState::IncompleteData
    );
    assert!(
        r.verifications
            .iter()
            .all(|v| !(v.element == "Fora" && (v.name == "taxa mínima" || v.name == "espaçamento")))
    );
    assert_eq!(
        at_element(&r, "armadura principal", "Laje L1 face -z x").state,
        CheckState::IncompleteData
    );
}

/// Contraprova r4: regiões recortadas em volta da abertura interrompem as
/// mesmas linhas que uma região inteira; a reposição é exigida.
#[test]
fn bars_cut_by_an_opening_do_not_depend_on_how_regions_are_drawn() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let f = floor(&host, false);
    openings(&host, &f, [0.6, 0.55, 1.2, 1.15]);
    let sets = json!([
        set(
            "Ix1",
            0,
            "-z",
            "x",
            0.01,
            0.2,
            rect(0.0, 0.0, 0.6, 4.0),
            main()
        ),
        set(
            "Ix2",
            0,
            "-z",
            "x",
            0.01,
            0.2,
            rect(1.2, 0.0, 4.0, 4.0),
            main()
        ),
        set(
            "Ix3",
            0,
            "-z",
            "x",
            0.01,
            0.2,
            rect(0.6, 0.0, 1.2, 0.55),
            main()
        ),
        set(
            "Ix4",
            0,
            "-z",
            "x",
            0.01,
            0.2,
            rect(0.6, 1.15, 1.2, 4.0),
            main()
        ),
    ]);
    let value = input(
        f.concrete,
        f.rule,
        json!([surface(f.surface, json!([]))]),
        sets.clone(),
        json!([]),
        0.05,
    );
    let id = check(&host, "Dividida", "surface_detailing", value);
    let r = run_checks(&host, mesh(1), &[id]).remove(0);
    let d = report(&r);
    let impact = d
        .openings
        .iter()
        .find(|x| x.face == SurfaceFace::Negative && x.direction == BarDirection::X)
        .unwrap();
    let offsets: Vec<f64> = impact.interrupted.iter().map(|b| b.offset_m).collect();
    assert_eq!(offsets.len(), 3, "{offsets:?}");
    for (o, hand) in offsets.iter().zip([0.7, 0.9, 1.1]) {
        close(*o, hand, 1e-9);
    }
    let pieces = &impact.interrupted[0].pieces;
    assert_eq!(d.bars[pieces[0]].set, "Ix1");
    close(d.bars[pieces[0]].end_m[0], 0.58, 1e-9);
    assert_eq!(d.bars[pieces[1]].set, "Ix2");
    close(d.bars[pieces[1]].start_m[0], 1.22, 1e-9);
    let replace = at_element(&r, "reposição na abertura", "Laje L1 / Shaft face -z x");
    close(replace.limit.unwrap(), 3.0 * a(0.01), 1e-12);
    assert_eq!(replace.state, CheckState::DoesNotSatisfy);
    // Barras da esquerda parando a 0,5 m da abertura, mais que lb(10) =
    // 0,4 m: a linha não é interrompida pela abertura (o vão sem barras é
    // escolha do detalhe, não corte pela abertura).
    let mut far = sets.clone();
    far[0]["region_m"] = rect(0.0, 0.0, 0.1, 4.0);
    let value = input(
        f.concrete,
        f.rule,
        json!([surface(f.surface, json!([]))]),
        far,
        json!([]),
        0.05,
    );
    let id = check(&host, "Longe", "surface_detailing", value);
    let r = run_checks(&host, mesh(1), &[id]).remove(0);
    let d = report(&r);
    assert!(
        d.openings
            .iter()
            .filter(|x| x.face == SurfaceFace::Negative && x.direction == BarDirection::X)
            .all(|x| x.interrupted.is_empty()),
        "{:#?}",
        d.openings
    );
}

/// Contraprova r5 e cobrimento lateral: com espaçamento 0,13114 m as 30
/// linhas ficam centradas (sobra igual nas duas bordas); barras que
/// terminam a 0,01 m da borda reprovam o cobrimento.
#[test]
fn lines_are_centred_and_cover_is_checked_at_every_edge() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let f = floor(&host, false);
    let value = |s: f64, region: Value| {
        input(
            f.concrete,
            f.rule,
            json!([surface(f.surface, json!([]))]),
            json!([set("Ix", 0, "-z", "x", 0.01, s, region, main())]),
            json!([]),
            0.05,
        )
    };
    let odd = check(
        &host,
        "Espaçamento quebrado",
        "surface_detailing",
        value(0.13114, rect(0.0, 0.0, 4.0, 4.0)),
    );
    let short = check(
        &host,
        "Região rente",
        "surface_detailing",
        value(0.1, rect(0.01, 0.0, 4.0, 4.0)),
    );
    let rs = run_checks(&host, mesh(1), &[odd, short]);
    let d = report(&rs[0]);
    assert_eq!(d.bars.len(), 30);
    let (lo, hi) = d
        .bars
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), b| {
            (l.min(b.start_m[1]), h.max(b.start_m[1]))
        });
    close(lo, (4.0 - 29.0 * 0.13114) / 2.0, 1e-9);
    close(lo, 4.0 - hi, 1e-9);
    let cover = at_element(&rs[0], "cobrimento", "Ix");
    close(cover.demand.unwrap(), 0.02, 1e-9);
    assert_eq!(cover.state, CheckState::Satisfies);
    let spacing = at_element(&rs[0], "espaçamento", "Ix");
    close(spacing.demand.unwrap(), 0.13114, 1e-9);
    let cover = at_element(&rs[1], "cobrimento", "Ix");
    close(cover.demand.unwrap(), 0.01, 1e-9);
    assert_eq!(cover.state, CheckState::DoesNotSatisfy);
}

/// Contraprova r6: armadura a 45°; a ponta perde c/sen 45° ao longo da
/// barra e fica a exatamente um cobrimento da borda.
#[test]
fn oblique_bars_keep_the_cover_perpendicular_to_the_edge() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let f = floor(&host, false);
    openings(&host, &f, [1.5, 1.5, 2.5, 2.5]);
    let mut s = surface(f.surface, json!([]));
    s["reinforcement_angle_deg"] = json!(45.0);
    let value = input(
        f.concrete,
        f.rule,
        json!([s]),
        json!([set(
            "Ix",
            0,
            "-z",
            "x",
            0.01,
            0.1,
            rect(-3.0, -3.0, 7.0, 7.0),
            main()
        )]),
        json!([]),
        0.05,
    );
    let id = check(&host, "45", "surface_detailing", value);
    let r = run_checks(&host, mesh(1), &[id]).remove(0);
    let d = report(&r);
    assert!(d.bars.len() > 50);
    let edge = |p: [f64; 2]| p[0].min(4.0 - p[0]).min(p[1]).min(4.0 - p[1]);
    let worst = d
        .bars
        .iter()
        .flat_map(|b| [edge(b.start_m), edge(b.end_m)])
        .fold(f64::INFINITY, f64::min);
    close(worst, 0.02, 1e-9);
    // Também na abertura: a menor distância das pontas à abertura é o
    // cobrimento, medido perpendicularmente à borda.
    let hole = |p: [f64; 2]| {
        let dx = (1.5 - p[0]).max(p[0] - 2.5).max(0.0);
        let dy = (1.5 - p[1]).max(p[1] - 2.5).max(0.0);
        dx.hypot(dy)
    };
    let nearest = d
        .bars
        .iter()
        .flat_map(|b| [hole(b.start_m), hole(b.end_m)])
        .fold(f64::INFINITY, f64::min);
    close(nearest, 0.02, 1e-9);
    for b in &d.bars {
        let t = [b.end_m[0] - b.start_m[0], b.end_m[1] - b.start_m[1]];
        close(t[0], t[1], 1e-9);
    }
    assert_eq!(
        at_element(&r, "cobrimento", "Ix").state,
        CheckState::Satisfies
    );
}

/// Contraprova r7: conectores longe do pilar, mais altos que a laje e
/// inclinados de outro ângulo reprovam.
#[test]
fn punching_studs_must_fit_the_slab_and_the_check() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let f = floor(&host, false);
    let shear = punching_check(&host, &f);
    let mut studs = studs(shear, 8);
    studs[0]["first_row_m"] = json!(1.5);
    studs[0]["height_m"] = json!(1.9);
    studs[0]["angle_deg"] = json!(45.0);
    let value = input(
        f.concrete,
        f.rule,
        json!([surface(f.surface, json!([]))]),
        json!([set(
            "Ix",
            0,
            "-z",
            "x",
            0.01,
            0.1,
            rect(0.0, 0.0, 4.0, 4.0),
            main()
        )]),
        studs,
        0.05,
    );
    let id = check(&host, "Punção longe", "surface_detailing", value);
    let r = run_checks(&host, mesh(1), &[id]).remove(0);
    let height = at_element(&r, "punção: altura", "Conectores");
    close(height.limit.unwrap(), 0.2 - 2.0 * 0.02, 1e-12);
    assert_eq!(height.state, CheckState::DoesNotSatisfy);
    let first = at_element(&r, "punção: primeira linha", "Conectores");
    assert_eq!(first.limit, Some(0.1));
    assert_eq!(first.state, CheckState::DoesNotSatisfy);
    let angle = at_element(&r, "punção: ângulo", "Conectores");
    close(angle.demand.unwrap(), 45.0, 1e-12);
    assert_eq!(angle.state, CheckState::DoesNotSatisfy);
    // As linhas seguem a 1,5 m e mais da face do pilar.
    let p = &report(&r).punching[0];
    let gap = |q: &[f64; 2]| {
        let (dx, dy) = (q[0].abs() - 0.15, q[1].abs() - 0.15);
        dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0)
    };
    close(gap(&p.studs_m[0]), 1.5, 1e-9);
}

/// Parede que encosta no meio de outra (encontro em T): as pontas caem no
/// interior da outra superfície e não são tratadas como livres.
#[test]
fn a_tee_junction_is_not_taken_as_a_free_end() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let (material, _) = setup(&host, 0.2, 0.2);
    let (ids, rule, concrete) = surfaces(
        &host,
        &[
            panel(
                "Mesa",
                material,
                "panel",
                [0.0; 3],
                [1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0],
                [4.0, 3.0],
            ),
            panel(
                "Alma",
                material,
                "panel",
                [2.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
                [2.0, 3.0],
            ),
        ],
    );
    let value = input(
        concrete,
        rule,
        json!([surface(ids[0], json!([])), surface(ids[1], json!([]))]),
        json!([
            set(
                "Mh",
                0,
                "+z",
                "x",
                0.01,
                0.2,
                rect(0.0, 0.0, 4.0, 3.0),
                main()
            ),
            set(
                "Ah",
                1,
                "+z",
                "x",
                0.01,
                0.2,
                rect(0.0, 0.0, 2.0, 3.0),
                main()
            ),
        ]),
        json!([]),
        0.05,
    );
    let id = check(&host, "Tê", "surface_detailing", value);
    let r = run_checks(&host, slender(), &[id]).remove(0);
    let tee = at_element(&r, "encontro em T", "Ah");
    assert_eq!(tee.state, CheckState::IncompleteData);
    assert!(tee.note.as_deref().unwrap().contains("'Mesa'"));
    assert!(
        r.verifications
            .iter()
            .all(|v| v.element != "Mh" || v.name != "encontro em T")
    );
}
