//! PRU-025: transferência de cargas e conservação entre componentes, pelo
//! serviço do projeto e o executável distribuível `prumo-solver-worker`.
//!
//! As referências são calculadas no próprio teste, à mão, a partir da
//! geometria declarada (áreas, volumes, estática de vigas isostáticas), sem
//! usar o código de distribuição. Tolerâncias fixadas antes da comparação.
use prumo_app::loads::{
    AreaLoad, LineLoad, LineTarget, LoadModelOptions, PointLoad, PointTarget, SelfWeightOptions,
    WallLoad, WallTarget,
};
use prumo_app::{
    AccessScope, LinearAnalysisOptions, LinearAnalysisReport, ProjectGrant, ProjectService,
    SurfaceMeshOptions,
};
use prumo_domain::Project;
use prumo_domain::model::ModelEdit;
use prumo_domain::surfaces::LocalPoint;
use serde_json::{Value, json};
use std::sync::atomic::AtomicBool;
use uuid::Uuid;

/// Tolerância das resultantes (relativa), fixada antes da comparação.
const TOL: f64 = 1.0e-6;
const G: f64 = 9.80665;
const RHO_CONCRETE: f64 = 2500.0;
const RHO_MASONRY: f64 = 1800.0;
const H: f64 = 3.0;
const T: f64 = 0.2;
const SIDE: f64 = 0.3;

fn service(directory: &tempfile::TempDir) -> ProjectService {
    ProjectService::open_scoped(
        directory.path().join("cargas.prumo"),
        ProjectGrant {
            project_id: None,
            scopes: vec![
                AccessScope::Read,
                AccessScope::Model,
                AccessScope::Calculation,
            ],
            disciplines: None,
        },
        "teste",
    )
    .unwrap()
    .with_solver_worker(env!("CARGO_BIN_EXE_prumo-solver-worker"))
}

fn edit(host: &ProjectService, value: Value) -> Project {
    let revision = host.read().unwrap().revision;
    let edit: ModelEdit = serde_json::from_value(value).unwrap();
    host.edit_model(revision, edit).unwrap()
}

fn coords(p: [f64; 3]) -> Value {
    json!({"point":"coordinates","position":{"values":p,"unit":"metre"}})
}

fn at_node(id: Uuid) -> Value {
    json!({"point":"node","node_id":id})
}

fn lp(x: f64, y: f64) -> LocalPoint {
    serde_json::from_value(json!({"x_m":x,"y_m":y})).unwrap()
}

fn material(host: &ProjectService, name: &str, density: f64) -> Uuid {
    let project = edit(
        host,
        json!({"edit":"add_material","material":{"name":name,"family":"concrete",
        "elastic_modulus":{"value":30.0,"unit":"gigapascal"},"density":{"value":density,"unit":"kilogram_per_cubic_metre"},"poisson_ratio":0.2}}),
    );
    project
        .model
        .materials
        .iter()
        .find(|m| m.name == name)
        .unwrap()
        .id
}

fn section(host: &ProjectService, width: f64, height: f64) -> Uuid {
    let id = Uuid::new_v4();
    edit(
        host,
        json!({"edit":"put_catalog_entry","entry":{"id":id,"revision":1,"name":format!("Ret {width}x{height}"),
        "source":{"publisher":"Prumo ensaio","reference":"Dimensões independentes","edition":"1","revision":"1","data_license":"Dado original","original_record":null},
        "applicability":[],"customization":null,"payload":{"kind":"section","shape":{"kind":"rectangle","width_m":width,"height_m":height}}}}),
    );
    id
}

/// Barra reta; devolve (objeto, barra analítica, nó inicial, nó final).
fn member(
    host: &ProjectService,
    name: &str,
    kind: &str,
    start: Value,
    end: Value,
    material: Uuid,
    section: Uuid,
) -> (Uuid, Uuid, Uuid, Uuid) {
    let id = Uuid::new_v4();
    // Ponto num nó existente: ligação explícita (nunca por coincidência).
    let connect = |p: &Value| (p["point"] == "node").then(|| p["node_id"].clone());
    let connections = json!([connect(&start), connect(&end)]);
    let project = edit(
        host,
        json!({"edit":"edit_framing","command":{"operation":"put_member","id":id,"input":{
        "name":name,"kind":kind,"path":{"kind":"straight","start":start,"end":end},
        "material_id":material,"sections":[{"fraction":0,"section_id":section}],"variation":"constant","alignment":"centroid",
        "eccentricity":{"values":[0,0,0],"unit":"metre"},"roll_degrees":0,"connections":connections}}}),
    );
    let m = project.model.analytical_members.last().unwrap();
    (id, m.id, m.start_node_id, m.end_node_id)
}

fn support(host: &ProjectService, node: Uuid, conditions: Value) -> Uuid {
    let id = Uuid::new_v4();
    edit(
        host,
        json!({"edit":"edit_mechanics","command":{"operation":"put_support","id":id,"support":{
        "name":format!("Apoio {id}"),"node_id":node,"frame":{"kind":"engineering"},
        "conditions":conditions,"template":"custom","justification":"Apoio de ensaio."}}}),
    );
    id
}

fn fixed() -> Value {
    json!([{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"}])
}

fn find_node(project: &Project, p: [f64; 3]) -> Uuid {
    project
        .model
        .analytical_nodes
        .iter()
        .find(|n| {
            let q = n.position_m.as_array();
            (0..3).all(|k| (q[k] - p[k]).abs() < 1e-9)
        })
        .unwrap()
        .id
}

fn run(host: &ProjectService, options: LinearAnalysisOptions) -> LinearAnalysisReport {
    let revision = host.read().unwrap().revision;
    host.run_linear_analysis(revision, options, &AtomicBool::new(false))
        .unwrap()
}

fn mesh(size: f64) -> SurfaceMeshOptions {
    SurfaceMeshOptions {
        target_size_m: Some(size),
        ..SurfaceMeshOptions::default()
    }
}

fn norm(v: [f64; 3]) -> f64 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

fn close(a: f64, b: f64, tol: f64) -> bool {
    (a - b).abs() <= tol * b.abs().max(1.0)
}

// ------------------------------------------------------------------ cenário 1

struct Floor {
    slab: Uuid,
    wall: Uuid,
    columns: Vec<(Uuid, Uuid)>,
    upper: Vec<(Uuid, Uuid)>,
    opening_free: Value,
    action: Uuid,
}

/// Pavimento irregular em L (6 x 6 m menos 3 x 3 m) com abertura de
/// 1,0 x 0,8 m, sobre seis pilares 0,3 x 0,3 m de 3 m engastados; dois
/// pilares nascem sobre a laje (apoio declarado da superfície) e uma parede
/// diagonal de alvenaria fica fora dos eixos. Níveis 0 m e 3 m.
const L_OUTLINE: [[f64; 2]; 6] = [
    [0.0, 0.0],
    [6.0, 0.0],
    [6.0, 3.0],
    [3.0, 3.0],
    [3.0, 6.0],
    [0.0, 6.0],
];
const OPENING: [[f64; 2]; 4] = [[1.0, 1.0], [2.0, 1.0], [2.0, 1.8], [1.0, 1.8]];
const UPPER: [[f64; 2]; 2] = [[4.5, 1.5], [1.5, 4.5]];
const WALL_START: [f64; 2] = [0.5, 3.5];
const WALL_END: [f64; 2] = [2.5, 5.0];
const WALL_HEIGHT: f64 = 2.7;
const WALL_T: f64 = 0.15;

fn build_floor(host: &ProjectService, with_opening: bool) -> Floor {
    host.create("Pavimento irregular", prumo_domain::LengthUnit::Metre)
        .unwrap();
    edit(
        host,
        json!({"edit":"edit_layout","command":{"operation":"put_level","id":Uuid::new_v4(),"name":"Térreo","elevation":"0 m"}}),
    );
    edit(
        host,
        json!({"edit":"edit_layout","command":{"operation":"put_level","id":Uuid::new_v4(),"name":"Piso 1","elevation":"3 m"}}),
    );
    let concrete = material(host, "Concreto de ensaio", RHO_CONCRETE);
    let masonry = material(host, "Alvenaria de ensaio", RHO_MASONRY);
    let col = section(host, SIDE, SIDE);
    let mut columns = Vec::new();
    for (k, c) in L_OUTLINE.iter().enumerate() {
        let (obj, m, base, _) = member(
            host,
            &format!("P{}", k + 1),
            "column",
            coords([c[0], c[1], 0.0]),
            coords([c[0], c[1], H]),
            concrete,
            col,
        );
        support(host, base, fixed());
        columns.push((obj, m));
    }
    let mut upper = Vec::new();
    for (k, c) in UPPER.iter().enumerate() {
        let (obj, m, _, _) = member(
            host,
            &format!("PN{}", k + 1),
            "column",
            coords([c[0], c[1], H]),
            coords([c[0], c[1], 2.0 * H]),
            concrete,
            col,
        );
        upper.push((obj, m));
    }
    let supports: Vec<Value> = columns
        .iter()
        .map(|(o, _)| *o)
        .zip(L_OUTLINE.iter())
        .chain(upper.iter().map(|(o, _)| *o).zip(UPPER.iter()))
        .map(|(id, c)| json!({"object_id":id,"point":{"x_m":c[0],"y_m":c[1]}}))
        .collect();
    let openings = if with_opening {
        json!([{"name":"Shaft","outline":OPENING.iter().map(|c| json!({"x_m":c[0],"y_m":c[1]})).collect::<Vec<_>>()}])
    } else {
        json!([])
    };
    let surface = json!({"name":"Laje L1","role":"analytical_source","material_id":concrete,
        "frame":{"origin_m":[0.0,0.0,H],"u":[1.0,0.0,0.0],"v":[0.0,1.0,0.0]},"kind":{"kind":"solid_slab"},
        "outline":L_OUTLINE.iter().map(|c| json!({"x_m":c[0],"y_m":c[1]})).collect::<Vec<_>>(),
        "openings":openings,"thickness_m":T,"regions":[],"supports":supports,"edge_conditions":[]});
    let project = edit(
        host,
        json!({"edit":"edit_surfaces","command":{"action":"create","surface":surface}}),
    );
    let slab = project
        .objects
        .iter()
        .find(|o| o.name == "Laje L1")
        .unwrap()
        .id;
    // Parede diagonal: plano vertical, base na face superior da laje.
    let d = [WALL_END[0] - WALL_START[0], WALL_END[1] - WALL_START[1]];
    let length = d[0].hypot(d[1]);
    let u = [d[0] / length, d[1] / length, 0.0];
    let wall = json!({"name":"Parede diagonal","role":"visual_only","material_id":masonry,
        "frame":{"origin_m":[WALL_START[0],WALL_START[1],H + T / 2.0],"u":u,"v":[0.0,0.0,1.0]},"kind":{"kind":"panel"},
        "outline":[{"x_m":0.0,"y_m":0.0},{"x_m":length,"y_m":0.0},{"x_m":length,"y_m":WALL_HEIGHT},{"x_m":0.0,"y_m":WALL_HEIGHT}],
        "openings":[],"thickness_m":WALL_T,"regions":[],"supports":[],"edge_conditions":[]});
    let project = edit(
        host,
        json!({"edit":"edit_surfaces","command":{"action":"create","surface":wall}}),
    );
    let wall = project
        .objects
        .iter()
        .find(|o| o.name == "Parede diagonal")
        .unwrap()
        .id;
    let top = find_node(&project, [UPPER[0][0], UPPER[0][1], 2.0 * H]);
    let project = edit(
        host,
        json!({"edit":"add_nodal_action","action":{"name":"Equipamento na cobertura","application_node_id":top,
        "force":{"values":[2.0,0.0,-40.0],"unit":"kilonewton"},"couple":{"values":[0,0,0],"unit":"newton_metre"},"frame":{"kind":"engineering"}}}),
    );
    Floor {
        slab,
        wall,
        columns,
        upper,
        opening_free: json!([[3.5, 0.5], [5.5, 0.5], [5.5, 2.5], [3.5, 2.5]]),
        action: project.model.actions[0].id,
    }
}

fn floor_loads(floor: &Floor) -> LoadModelOptions {
    let region: Vec<LocalPoint> = floor
        .opening_free
        .as_array()
        .unwrap()
        .iter()
        .map(|p| lp(p[0].as_f64().unwrap(), p[1].as_f64().unwrap()))
        .collect();
    LoadModelOptions {
        self_weight: Some(SelfWeightOptions::default()),
        area_loads: vec![
            AreaLoad {
                id: "sc_geral".into(),
                case_id: "sobrecarga".into(),
                origin: "uso".into(),
                surface_id: floor.slab,
                pressure_pa: 2000.0,
                direction: [0.0, 0.0, -1.0],
                region: None,
            },
            AreaLoad {
                id: "sc_deposito".into(),
                case_id: "sobrecarga".into(),
                origin: "depósito".into(),
                surface_id: floor.slab,
                pressure_pa: 3000.0,
                direction: [0.0, 0.0, -1.0],
                region: Some(region),
            },
        ],
        line_loads: vec![LineLoad {
            id: "guarda_corpo".into(),
            case_id: "sobrecarga".into(),
            origin: "guarda-corpo".into(),
            target: LineTarget::Surface {
                surface_id: floor.slab,
                start: lp(2.8, 3.2),
                end: lp(2.8, 5.8),
            },
            start_n_per_m: [0.0, 0.0, -1000.0],
            end_n_per_m: [0.0, 0.0, -2500.0],
        }],
        point_loads: vec![PointLoad {
            id: "maquina".into(),
            case_id: "equipamentos".into(),
            origin: "equipamento".into(),
            target: PointTarget::Surface {
                surface_id: floor.slab,
                point: lp(2.3, 2.1),
            },
            force_n: [0.0, 0.0, -7000.0],
        }],
        wall_loads: vec![WallLoad {
            id: "parede_diagonal".into(),
            case_id: "paredes".into(),
            wall_id: floor.wall,
            target: WallTarget::Surface {
                surface_id: floor.slab,
            },
        }],
        tributary_surfaces: vec![],
        trace: vec!["maquina".into(), "parede_diagonal".into()],
    }
}

fn case<'a>(
    ledger: &'a prumo_app::ledger::LoadBalanceReport,
    id: &str,
) -> &'a prumo_app::ledger::CaseBalance {
    ledger.cases.iter().find(|c| c.case == id).unwrap()
}

#[test]
fn irregular_floor_with_opening_and_off_axis_wall_closes_per_case_and_storey() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let floor = build_floor(&host, true);
    let options = LinearAnalysisOptions {
        surfaces: mesh(0.75),
        loads: floor_loads(&floor),
        ..LinearAnalysisOptions::default()
    };
    let report = run(&host, options);
    assert_eq!(report.status, "solved", "{:#?}", report.translation_issues);
    assert!(
        report.translation_warnings.is_empty(),
        "{:#?}",
        report.translation_warnings
    );
    let ledger = report.load_balance.as_ref().unwrap();
    assert_eq!(ledger.status, "closed", "{}", diagnose(ledger));
    assert!(!ledger.engineering_release);
    assert_eq!(ledger.storeys.len(), 2);
    for c in &ledger.cases {
        assert!(c.passed, "{}: {:#?}", c.case, c.relative_error);
        assert!(
            c.relative_error <= TOL && c.distribution_error <= TOL,
            "{}",
            c.case
        );
        assert_eq!(c.storeys.len(), 2);
        for s in &c.storeys {
            assert!(
                s.relative_error <= TOL,
                "{} {}: {}",
                c.case,
                s.name,
                s.relative_error
            );
        }
        // Reações equilibram o aplicado.
        for k in 0..3 {
            assert!(
                (c.applied_force_n[k] + c.reactions_force_n[k]).abs()
                    <= TOL * norm(c.applied_force_n).max(1.0)
            );
        }
    }

    // Referências à mão.
    let l_area = 6.0 * 3.0 + 3.0 * 3.0; // 27 m²
    let opening_area = 1.0 * 0.8;
    let net = l_area - opening_area;
    let sc = case(ledger, "sobrecarga");
    let region_area = 2.0 * 2.0;
    let line_total = (1000.0 + 2500.0) / 2.0 * 2.6;
    let expected = 2000.0 * net + 3000.0 * region_area + line_total;
    assert!(
        close(-sc.applied_force_n[2], expected, TOL),
        "{} {}",
        sc.applied_force_n[2],
        expected
    );
    // Pavimento superior (Piso 1) recebe tudo e transmite tudo ao térreo.
    let piso = sc.storeys.iter().find(|s| s.name == "Piso 1").unwrap();
    assert!(close(-piso.transmitted_below_force_n[2], expected, TOL));
    let terreo = sc.storeys.iter().find(|s| s.name == "Térreo").unwrap();
    assert!(close(terreo.reactions_force_n[2], expected, TOL));

    // Parede: 1800 × g × 0,15 × comprimento × 2,7.
    let length = (WALL_END[0] - WALL_START[0]).hypot(WALL_END[1] - WALL_START[1]);
    let wall_weight = RHO_MASONRY * G * WALL_T * length * WALL_HEIGHT;
    let paredes = case(ledger, "paredes");
    assert!(close(-paredes.applied_force_n[2], wall_weight, TOL));
    // Momento da parede em torno de X e Y: o peso age no centro da base.
    let reference = ledger.reference_m;
    let cx = (WALL_START[0] + WALL_END[0]) / 2.0 - reference[0];
    let cy = (WALL_START[1] + WALL_END[1]) / 2.0 - reference[1];
    let m = paredes.applied_moment_nm;
    assert!(close(m[0], -wall_weight * cy, TOL), "{m:?}");
    assert!(close(m[1], wall_weight * cx, TOL), "{m:?}");

    // Peso próprio: laje + pilares − volumes comuns contados pela laje.
    let col_area = SIDE * SIDE;
    let lower = 6.0 * col_area * H;
    let upper = 2.0 * col_area * H;
    // Frações da seção dentro do material: cantos convexos 1/4, canto
    // reentrante 3/4, pilares que nascem no interior 1.
    let fractions = [0.25, 0.25, 0.25, 0.75, 0.25, 0.25, 1.0, 1.0];
    let deduced: f64 = fractions.iter().map(|f| f * col_area * T / 2.0).sum();
    let expected_sw = RHO_CONCRETE * G * (T * net + lower + upper - deduced);
    let pp = case(ledger, "peso_proprio");
    assert!(
        close(-pp.applied_force_n[2], expected_sw, TOL),
        "{} {}",
        -pp.applied_force_n[2],
        expected_sw
    );
    let origins: Vec<&str> = pp.by_origin.iter().map(|o| o.origin.as_str()).collect();
    assert!(origins.contains(&"peso_proprio") && origins.contains(&"deducao_sobreposicao"));

    // Ações rastreadas: caminho laje -> pilares -> apoios.
    let trace = ledger
        .traces
        .iter()
        .find(|t| t.load_id == "maquina")
        .unwrap();
    assert!(trace.closed);
    assert_eq!(trace.path.first().unwrap(), &floor.slab.to_string());
    assert!(trace.supports.len() >= 3);
    let tr = case(ledger, &trace.case);
    assert!(close(-tr.applied_force_n[2], 7000.0, TOL));
    let shares: f64 = tr.supports.iter().map(|s| s.share).sum();
    assert!(close(shares, 1.0, TOL), "{shares}");
    // A laje entrega aos pilares toda a carga da máquina.
    let slab_flow = tr
        .components
        .iter()
        .find(|c| c.component == floor.slab.to_string())
        .unwrap();
    let delivered: f64 = slab_flow
        .interfaces
        .iter()
        .filter(|i| {
            i.neighbors
                .iter()
                .any(|n| floor.columns.iter().any(|(o, _)| &o.to_string() == n))
        })
        .map(|i| i.share)
        .sum();
    assert!(close(delivered, 1.0, TOL), "{delivered}");

    // Ação nodal na cobertura: pilar nascente -> laje -> pilares.
    let acoes = case(ledger, "acoes");
    let pn1 = acoes
        .components
        .iter()
        .find(|c| c.component == floor.upper[0].0.to_string())
        .unwrap();
    let into_slab: f64 = pn1
        .interfaces
        .iter()
        .filter(|i| i.neighbors.contains(&floor.slab.to_string()))
        .map(|i| i.force_n[2])
        .sum();
    assert!(close(into_slab, -40_000.0, TOL), "{into_slab}");
    let _ = floor.action;
}

fn diagnose(ledger: &prumo_app::ledger::LoadBalanceReport) -> String {
    let mut out = String::new();
    for c in &ledger.cases {
        out += &format!(
            "{} passed={} rel={:.3e} dist={:.3e} node={:.3e} group={:.3e}\n",
            c.case,
            c.passed,
            c.relative_error,
            c.distribution_error,
            c.node_balance_error,
            c.constraint_balance_error
        );
        for s in &c.storeys {
            out += &format!(
                "  pav {} err={:.3e} res={:?}\n",
                s.name, s.relative_error, s.residual_force_n
            );
        }
        for k in &c.components {
            if k.closure_error > 1e-6 {
                out += &format!("  comp {} err={:.3e}\n", k.name, k.closure_error);
            }
        }
    }
    out
}

// ------------------------------------------------------------------ vigas

fn conditions(fixed_dofs: [bool; 6], spring_z: Option<f64>) -> Value {
    let list: Vec<Value> = (0..6)
        .map(|k| match spring_z {
            Some(value) if k == 2 => {
                json!({"kind":"spring","stiffness":{"value":value,"unit":"kilonewton_per_metre"}})
            }
            _ if fixed_dofs[k] => json!({"kind":"fixed"}),
            _ => json!({"kind":"free"}),
        })
        .collect();
    Value::Array(list)
}

fn release_bending(host: &ProjectService, member: Uuid, end: &str) {
    edit(
        host,
        json!({"edit":"edit_mechanics","command":{"operation":"put_release","id":Uuid::new_v4(),"release":{
        "member_id":member,"end":end,"conditions":[{"kind":"continuous"},{"kind":"continuous"},{"kind":"continuous"},
        {"kind":"continuous"},{"kind":"released"},{"kind":"released"}],"template":"hinge","justification":"Articulação Gerber."}}}),
    );
}

fn reaction_z(report: &LinearAnalysisReport, case: &str, node: Uuid) -> f64 {
    let result = report.result.as_ref().unwrap();
    let c = result.cases.iter().find(|c| c.id == case).unwrap();
    c.reactions
        .iter()
        .find(|r| r.node == node.to_string())
        .map_or(0.0, |r| r.force_n[2])
}

/// Viga Gerber: A (apoio fixo) — B (apoio) — balanço até a articulação C —
/// D (apoio). L1 = 4 m, c = 1 m, L2 = 3 m; P = 10 kN a a = 1 m de C.
#[test]
fn gerber_beam_load_is_traced_through_the_hinge_with_hand_values() {
    let (l1, c, l2, a, p) = (4.0, 1.0, 3.0, 1.0, 10_000.0);
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    host.create("Gerber", prumo_domain::LengthUnit::Metre)
        .unwrap();
    let steel = material(&host, "Material de ensaio", RHO_CONCRETE);
    // Seção 0,1 x 0,1 m: L/h ≥ 10 em todos os trechos (a estática não
    // depende da seção).
    let sec = section(&host, 0.1, 0.1);
    let (_, _, na2, nb) = member(
        &host,
        "V1a",
        "beam",
        coords([0.0; 3]),
        coords([l1, 0.0, 0.0]),
        steel,
        sec,
    );
    let (v1b, _, _, nc2) = member(
        &host,
        "V1b",
        "beam",
        at_node(nb),
        coords([l1 + c, 0.0, 0.0]),
        steel,
        sec,
    );
    let (v2, m2b, _, nd2) = member(
        &host,
        "V2",
        "beam",
        at_node(nc2),
        coords([l1 + c + l2, 0.0, 0.0]),
        steel,
        sec,
    );
    support(
        &host,
        na2,
        conditions([true, true, true, true, false, false], None),
    );
    support(
        &host,
        nb,
        conditions([false, true, true, false, false, false], None),
    );
    support(
        &host,
        nd2,
        conditions([false, true, true, false, false, false], None),
    );
    release_bending(&host, m2b, "start");
    let loads = LoadModelOptions {
        point_loads: vec![PointLoad {
            id: "p".into(),
            case_id: "concentrada".into(),
            origin: "equipamento".into(),
            target: PointTarget::Member {
                member_id: m2b,
                distance_m: a,
                eccentricity_m: [0.0; 3],
            },
            force_n: [0.0, 0.0, -p],
        }],
        trace: vec!["p".into()],
        ..LoadModelOptions::default()
    };
    let report = run(
        &host,
        LinearAnalysisOptions {
            loads,
            ..LinearAnalysisOptions::default()
        },
    );
    assert_eq!(
        report.status,
        "solved",
        "{:#?} {:#?}",
        report.translation_issues,
        report.result.as_ref().map(|r| &r.diagnostics)
    );
    // Referências à mão (estática da viga Gerber).
    let vc = p * (l2 - a) / l2;
    let rd = p * a / l2;
    let rb = vc * (l1 + c) / l1;
    let ra = -vc * c / l1;
    let case = "concentrada";
    assert!(close(reaction_z(&report, case, nd2), rd, TOL));
    assert!(close(reaction_z(&report, case, nb), rb, TOL));
    assert!(
        close(reaction_z(&report, case, na2), ra, TOL),
        "{}",
        reaction_z(&report, case, na2)
    );
    let ledger = report.load_balance.as_ref().unwrap();
    assert_eq!(ledger.status, "closed", "{}", diagnose(ledger));
    let trace = &ledger.traces[0];
    assert!(trace.closed);
    // Caminho: V2 -> (articulação) V1b -> V1a e apoios.
    assert!(trace.path.contains(&v2.to_string()) && trace.path.contains(&v1b.to_string()));
    assert_eq!(trace.supports.len(), 3);
    let tr = case_of(ledger, &trace.case);
    let v2_flow = tr
        .components
        .iter()
        .find(|c| c.component == v2.to_string())
        .unwrap();
    let through_hinge = v2_flow
        .interfaces
        .iter()
        .find(|i| i.neighbors.contains(&v1b.to_string()))
        .unwrap();
    assert!(
        close(-through_hinge.force_n[2], vc, TOL),
        "{:?}",
        through_hinge.force_n
    );
    assert!(close(through_hinge.share, vc / p, TOL));
    let to_support = v2_flow
        .interfaces
        .iter()
        .find(|i| i.neighbors == vec!["apoio".to_string()])
        .unwrap();
    assert!(close(-to_support.force_n[2], rd, TOL));
    // Momento nulo transmitido pela articulação (eixo Y global).
    assert!(through_hinge.nodes.len() == 1);
}

fn case_of<'a>(
    ledger: &'a prumo_app::ledger::LoadBalanceReport,
    id: &str,
) -> &'a prumo_app::ledger::CaseBalance {
    ledger.cases.iter().find(|c| c.case == id).unwrap()
}

/// Viga contínua A—B—C (vãos iguais L), P no meio do vão AB, apoio C por
/// mola k. Flexibilidade à mão (Euler-Bernoulli): com C liberado, θ_B =
/// P·L²/16EI e a ponta C sobe δ0 = P·L³/16EI; uma força unitária em C desloca
/// f = 2L³/3EI. R_C = −k·δ0/(1 + k·f); R_A = P/2 + R_C; R_B = P/2 − 2R_C.
#[test]
fn spring_support_changes_the_distribution_as_the_hand_flexibility_predicts() {
    let (l, p, side, e): (f64, f64, f64, f64) = (4.0, 10_000.0, 0.3, 30.0e9);
    let ei = e * side.powi(4) / 12.0;
    let results: Vec<(Option<f64>, [f64; 3])> = [None, Some(500.0), Some(50.0)]
        .into_iter()
        .map(|spring| {
            let directory = tempfile::tempdir().unwrap();
            let host = service(&directory);
            host.create("Contínua", prumo_domain::LengthUnit::Metre)
                .unwrap();
            let mat = material(&host, "Material de ensaio", RHO_CONCRETE);
            let sec = section(&host, side, side);
            let (_, m1, na, nb) = member(
                &host,
                "V1",
                "beam",
                coords([0.0; 3]),
                coords([l, 0.0, 0.0]),
                mat,
                sec,
            );
            let (_, _, _, nc) = member(
                &host,
                "V2",
                "beam",
                at_node(nb),
                coords([2.0 * l, 0.0, 0.0]),
                mat,
                sec,
            );
            support(
                &host,
                na,
                conditions([true, true, true, true, false, false], None),
            );
            support(
                &host,
                nb,
                conditions([false, true, true, false, false, false], None),
            );
            support(
                &host,
                nc,
                conditions([false, true, true, false, false, false], spring),
            );
            let loads = LoadModelOptions {
                point_loads: vec![PointLoad {
                    id: "p".into(),
                    case_id: "p".into(),
                    origin: "ensaio".into(),
                    target: PointTarget::Member {
                        member_id: m1,
                        distance_m: l / 2.0,
                        eccentricity_m: [0.0; 3],
                    },
                    force_n: [0.0, 0.0, -p],
                }],
                ..LoadModelOptions::default()
            };
            let report = run(
                &host,
                LinearAnalysisOptions {
                    loads,
                    ..LinearAnalysisOptions::default()
                },
            );
            assert_eq!(report.status, "solved", "{:#?}", report.translation_issues);
            assert_eq!(report.load_balance.as_ref().unwrap().status, "closed");
            (
                spring,
                [
                    reaction_z(&report, "p", na),
                    reaction_z(&report, "p", nb),
                    reaction_z(&report, "p", nc),
                ],
            )
        })
        .collect();
    let delta0 = p * l.powi(3) / (16.0 * ei);
    let f = 2.0 * l.powi(3) / (3.0 * ei);
    for (spring, r) in &results {
        let rc = match spring {
            None => -delta0 / f,
            Some(k) => {
                let k = k * 1.0e3;
                -k * delta0 / (1.0 + k * f)
            }
        };
        // Reação para cima positiva; a carga é para baixo.
        let expected = [p / 2.0 + rc, p / 2.0 - 2.0 * rc, rc];
        for k in 0..3 {
            assert!(
                close(r[k], expected[k], TOL),
                "{spring:?} {k}: {} {}",
                r[k],
                expected[k]
            );
        }
    }
    // A mola muda a distribuição de forma verificável.
    assert!((results[0].1[2] - results[1].1[2]).abs() > 100.0);
}

// ------------------------------------------------------------------ área tributária

struct Tributary {
    slab: Uuid,
    beams: Vec<(Uuid, Uuid)>,
    corners: Vec<Uuid>,
}

/// Laje 4 x 6 m, 0,10 m, não modelada como casca: as quatro bordas apoiam em
/// vigas 0,3 x 0,3 m pelo eixo da borda, com os cantos apoiados.
fn build_tributary(host: &ProjectService, opening: bool) -> Tributary {
    build_tributary_with(host, opening, 0.0, H)
}

/// Como [`build_tributary`], com o primeiro nó da viga V1 deslocado `gap`
/// metros ao longo da borda e as vigas na cota `beam_z`.
fn build_tributary_with(host: &ProjectService, opening: bool, gap: f64, beam_z: f64) -> Tributary {
    host.create("Laje sobre vigas", prumo_domain::LengthUnit::Metre)
        .unwrap();
    let mat = material(host, "Concreto de ensaio", RHO_CONCRETE);
    let sec = section(host, SIDE, SIDE);
    let pts = [[0.0, 0.0], [4.0, 0.0], [4.0, 6.0], [0.0, 6.0]];
    let mut beams = Vec::new();
    let mut corners: Vec<Uuid> = Vec::new();
    for k in 0..4 {
        let a = pts[k];
        let b = pts[(k + 1) % 4];
        let start = if k == 0 {
            coords([a[0] + gap, a[1], beam_z])
        } else {
            at_node(corners[k])
        };
        let end = if k == 3 {
            at_node(corners[0])
        } else {
            coords([b[0], b[1], beam_z])
        };
        let (obj, m, s, e) = member(host, &format!("V{}", k + 1), "beam", start, end, mat, sec);
        if k == 0 {
            corners.push(s);
        }
        if k < 3 {
            corners.push(e);
        }
        beams.push((obj, m));
    }
    for (k, node) in corners.iter().enumerate() {
        // Cantos: translações presas (o anel de vigas é estável e simétrico).
        let _ = k;
        support(
            host,
            *node,
            conditions([true, true, true, false, false, false], None),
        );
    }
    let openings = if opening {
        json!([{"name":"Furo","outline":[{"x_m":1.0,"y_m":1.0},{"x_m":2.0,"y_m":1.0},{"x_m":2.0,"y_m":2.0},{"x_m":1.0,"y_m":2.0}]}])
    } else {
        json!([])
    };
    let surface = json!({"name":"Laje tributária","role":"analytical_source","material_id":mat,
        "frame":{"origin_m":[0.0,0.0,H],"u":[1.0,0.0,0.0],"v":[0.0,1.0,0.0]},"kind":{"kind":"solid_slab"},
        "outline":pts.iter().map(|c| json!({"x_m":c[0],"y_m":c[1]})).collect::<Vec<_>>(),
        "openings":openings,"thickness_m":0.1,"regions":[],"supports":[],
        "edge_conditions":beams.iter().enumerate().map(|(k, (o, _))| json!({"edge":k,"behavior":{"kind":"candidate_support","object_id":o}})).collect::<Vec<_>>()});
    let project = edit(
        host,
        json!({"edit":"edit_surfaces","command":{"action":"create","surface":surface}}),
    );
    let slab = project
        .objects
        .iter()
        .find(|o| o.name == "Laje tributária")
        .unwrap()
        .id;
    Tributary {
        slab,
        beams,
        corners,
    }
}

#[test]
fn tributary_rule_matches_hand_areas_and_removes_the_beam_slab_overlap() {
    let p = 5000.0;
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let t = build_tributary(&host, false);
    let loads = LoadModelOptions {
        self_weight: Some(SelfWeightOptions::default()),
        area_loads: vec![AreaLoad {
            id: "uso".into(),
            case_id: "sobrecarga".into(),
            origin: "uso".into(),
            surface_id: t.slab,
            pressure_pa: p,
            direction: [0.0, 0.0, -1.0],
            region: None,
        }],
        tributary_surfaces: vec![t.slab],
        ..LoadModelOptions::default()
    };
    let report = run(
        &host,
        LinearAnalysisOptions {
            loads,
            ..LinearAnalysisOptions::default()
        },
    );
    assert_eq!(report.status, "solved", "{:#?}", report.translation_issues);
    assert!(
        report.surfaces.is_empty(),
        "a laje tributária não vira casca"
    );
    let ledger = report.load_balance.as_ref().unwrap();
    assert_eq!(ledger.status, "closed", "{}", diagnose(ledger));
    // Células à mão: bordas curtas (4 m) 4 m², longas (6 m) 8 m².
    let summary = &ledger.tributary[0];
    let areas: Vec<f64> = summary.edges.iter().map(|e| e.cell_area_m2).collect();
    for (k, expected) in [4.0, 8.0, 4.0, 8.0].iter().enumerate() {
        assert!(close(areas[k], *expected, 1e-9), "{areas:?}");
    }
    let sc = case_of(ledger, "sobrecarga");
    for (k, (obj, _)) in t.beams.iter().enumerate() {
        let flow = sc
            .components
            .iter()
            .find(|c| c.component == obj.to_string())
            .unwrap();
        assert!(close(-flow.applied_force_n[2], p * areas[k], TOL));
    }
    // Cada canto recebe metade de cada viga adjacente: (4 + 8)/2 · p.
    for node in &t.corners {
        assert!(close(
            reaction_z(&report, "sobrecarga", *node),
            6.0 * p,
            TOL
        ));
    }
    // Peso próprio: laje + vigas − faixa da viga dentro da laje (0,15 m de
    // largura × 0,10 m de altura comum ao longo dos 20 m de bordas).
    let expected = RHO_CONCRETE * G * (0.1 * 24.0 + SIDE * SIDE * 20.0 - 0.15 * 0.1 * 20.0);
    let pp = case_of(ledger, "peso_proprio");
    assert!(
        close(-pp.applied_force_n[2], expected, TOL),
        "{} {}",
        -pp.applied_force_n[2],
        expected
    );
    assert_eq!(
        pp.by_origin
            .iter()
            .filter(|o| o.origin == "deducao_sobreposicao")
            .count(),
        1
    );
}

#[test]
fn tributary_rule_outside_its_domain_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let t = build_tributary(&host, true);
    let loads = LoadModelOptions {
        tributary_surfaces: vec![t.slab],
        ..LoadModelOptions::default()
    };
    let report = run(
        &host,
        LinearAnalysisOptions {
            loads,
            ..LinearAnalysisOptions::default()
        },
    );
    assert_eq!(report.status, "refused_by_translation");
    assert!(
        report
            .translation_issues
            .iter()
            .any(|i| i.code == "tributary_outside_domain")
    );
    assert!(report.load_balance.is_none());
}

// ------------------------------------------------------------------ peso próprio

#[test]
fn self_weight_counts_each_object_once_and_skips_rigid_end_zones() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    host.create("Peso próprio", prumo_domain::LengthUnit::Metre)
        .unwrap();
    let mat = material(&host, "Concreto de ensaio", RHO_CONCRETE);
    let sec = section(&host, SIDE, SIDE);
    let (_, m, a, _) = member(
        &host,
        "V1",
        "beam",
        coords([0.0, 0.0, 0.0]),
        coords([5.0, 0.0, 0.0]),
        mat,
        sec,
    );
    support(&host, a, fixed());
    // Trecho rígido de 0,4 m no início (região do nó do pilar).
    edit(
        &host,
        json!({"edit":"edit_mechanics","command":{"operation":"put_offset","id":Uuid::new_v4(),"offset":{
        "member_id":m,"start":{"values":[0.4,0.0,0.0],"unit":"metre"},"end":{"values":[0.0,0.0,0.0],"unit":"metre"},
        "justification":"Região do nó rígido."}}}),
    );
    let loads = LoadModelOptions {
        self_weight: Some(SelfWeightOptions::default()),
        ..LoadModelOptions::default()
    };
    let report = run(
        &host,
        LinearAnalysisOptions {
            loads,
            ..LinearAnalysisOptions::default()
        },
    );
    assert_eq!(report.status, "solved", "{:#?}", report.translation_issues);
    let ledger = report.load_balance.as_ref().unwrap();
    let pp = case_of(ledger, "peso_proprio");
    let expected = RHO_CONCRETE * G * SIDE * SIDE * (5.0 - 0.4);
    assert!(
        close(-pp.applied_force_n[2], expected, TOL),
        "{}",
        -pp.applied_force_n[2]
    );
    let record = ledger
        .records
        .iter()
        .find(|r| r.origin == "peso_proprio")
        .unwrap();
    assert!(record.notes.iter().any(|n| n.contains("Trechos rígidos")));
    assert!(
        record.source_ids.contains(&mat),
        "origem da densidade registrada"
    );
}

/// Laje-casca 4 x 4 m, 0,20 m, sobre quatro pilares, e uma viga 0,3 x 0,3 m
/// no plano médio da laje (y = 2 m), apoiada nas próprias extremidades. A
/// laje conta o volume comum; a viga deduz a sua parte dentro da espessura.
/// A representação equivalente (barra ligada ao objeto da laje) é recusada
/// pelo modelo: não há segunda representação silenciosa a contar.
#[test]
fn beam_inside_a_shell_slab_is_not_counted_twice() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    host.create("Viga na laje", prumo_domain::LengthUnit::Metre)
        .unwrap();
    let mat = material(&host, "Concreto de ensaio", RHO_CONCRETE);
    let sec = section(&host, SIDE, SIDE);
    let pts = [[0.0, 0.0], [4.0, 0.0], [4.0, 4.0], [0.0, 4.0]];
    let mut columns = Vec::new();
    for (k, c) in pts.iter().enumerate() {
        let (obj, _, base, _) = member(
            &host,
            &format!("P{k}"),
            "column",
            coords([c[0], c[1], 0.0]),
            coords([c[0], c[1], H]),
            mat,
            sec,
        );
        support(&host, base, fixed());
        columns.push(obj);
    }
    let (_, beam, a, b) = member(
        &host,
        "V-interna",
        "beam",
        coords([0.0, 2.0, H]),
        coords([4.0, 2.0, H]),
        mat,
        sec,
    );
    support(
        &host,
        a,
        conditions([true, true, true, true, false, false], None),
    );
    support(
        &host,
        b,
        conditions([false, true, true, false, false, false], None),
    );
    let surface = json!({"name":"Laje","role":"analytical_source","material_id":mat,
        "frame":{"origin_m":[0.0,0.0,H],"u":[1.0,0.0,0.0],"v":[0.0,1.0,0.0]},"kind":{"kind":"solid_slab"},
        "outline":pts.iter().map(|c| json!({"x_m":c[0],"y_m":c[1]})).collect::<Vec<_>>(),
        "openings":[],"thickness_m":T,"regions":[],
        "supports":columns.iter().zip(&pts).map(|(id, c)| json!({"object_id":id,"point":{"x_m":c[0],"y_m":c[1]}})).collect::<Vec<_>>(),
        "edge_conditions":[]});
    let project = edit(
        &host,
        json!({"edit":"edit_surfaces","command":{"action":"create","surface":surface}}),
    );
    let slab = project
        .objects
        .iter()
        .find(|o| o.name == "Laje")
        .unwrap()
        .id;
    let revision = host.read().unwrap().revision;
    let link: ModelEdit = serde_json::from_value(
        json!({"edit":"link_physical_analytical","physical_id":slab,"analytical_id":beam}),
    )
    .unwrap();
    assert!(
        host.edit_model(revision, link).is_err(),
        "segunda representação da laje recusada"
    );
    let loads = LoadModelOptions {
        self_weight: Some(SelfWeightOptions::default()),
        ..LoadModelOptions::default()
    };
    let report = run(
        &host,
        LinearAnalysisOptions {
            surfaces: mesh(1.0),
            loads,
            ..LinearAnalysisOptions::default()
        },
    );
    assert_eq!(report.status, "solved", "{:#?}", report.translation_issues);
    // A viga toca a laje sem ligação declarada: aviso, sem ligação.
    assert!(
        report
            .translation_warnings
            .iter()
            .any(|w| w.code == "member_node_on_surface_without_connection")
    );
    let ledger = report.load_balance.as_ref().unwrap();
    assert_eq!(ledger.status, "closed", "{}", diagnose(ledger));
    let total = -case_of(ledger, "peso_proprio").applied_force_n[2];
    let slab_w = RHO_CONCRETE * G * T * 16.0;
    let columns_w = RHO_CONCRETE * G * 4.0 * SIDE * SIDE * H;
    let joints = RHO_CONCRETE * G * 4.0 * 0.25 * SIDE * SIDE * T / 2.0;
    let beam_w = RHO_CONCRETE * G * SIDE * SIDE * 4.0;
    // Volume comum viga–laje: 4 m × 0,30 m × 0,20 m (altura comum = espessura).
    let common = RHO_CONCRETE * G * 4.0 * SIDE * T;
    assert!(
        close(total, slab_w + columns_w - joints + beam_w - common, TOL),
        "{total}"
    );
}

/// Pilar interno com um terço da seção dentro de uma abertura: só a parte
/// dentro do material da laje é deduzida do pilar.
#[test]
fn column_partly_inside_an_opening_deducts_only_the_part_inside_the_slab() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    host.create("Pilar na abertura", prumo_domain::LengthUnit::Metre)
        .unwrap();
    let mat = material(&host, "Concreto de ensaio", RHO_CONCRETE);
    let sec = section(&host, SIDE, SIDE);
    let pts = [[0.0, 0.0], [4.0, 0.0], [4.0, 4.0], [0.0, 4.0], [2.0, 2.0]];
    let mut columns = Vec::new();
    for (k, c) in pts.iter().enumerate() {
        let (obj, _, base, _) = member(
            &host,
            &format!("P{k}"),
            "column",
            coords([c[0], c[1], 0.0]),
            coords([c[0], c[1], H]),
            mat,
            sec,
        );
        support(&host, base, fixed());
        columns.push(obj);
    }
    // Abertura de 0,75 × 0,80 m a partir de x = 2,05: cobre a faixa
    // 2,05 a 2,15 m da seção 0,30 × 0,30 m do pilar central (1/3 da seção).
    let opening = [[2.05, 1.6], [2.8, 1.6], [2.8, 2.4], [2.05, 2.4]];
    let surface = json!({"name":"Laje","role":"analytical_source","material_id":mat,
        "frame":{"origin_m":[0.0,0.0,H],"u":[1.0,0.0,0.0],"v":[0.0,1.0,0.0]},"kind":{"kind":"solid_slab"},
        "outline":pts[..4].iter().map(|c| json!({"x_m":c[0],"y_m":c[1]})).collect::<Vec<_>>(),
        "openings":[{"name":"Furo","outline":opening.iter().map(|c| json!({"x_m":c[0],"y_m":c[1]})).collect::<Vec<_>>()}],
        "thickness_m":T,"regions":[],
        "supports":columns.iter().zip(&pts).map(|(id, c)| json!({"object_id":id,"point":{"x_m":c[0],"y_m":c[1]}})).collect::<Vec<_>>(),
        "edge_conditions":[]});
    edit(
        &host,
        json!({"edit":"edit_surfaces","command":{"action":"create","surface":surface}}),
    );
    let report = run(
        &host,
        LinearAnalysisOptions {
            surfaces: mesh(0.5),
            loads: LoadModelOptions {
                self_weight: Some(SelfWeightOptions::default()),
                ..LoadModelOptions::default()
            },
            ..LinearAnalysisOptions::default()
        },
    );
    assert_eq!(report.status, "solved", "{:#?}", report.translation_issues);
    let ledger = report.load_balance.as_ref().unwrap();
    assert_eq!(ledger.status, "closed", "{}", diagnose(ledger));
    let total = -case_of(ledger, "peso_proprio").applied_force_n[2];
    let slab_w = RHO_CONCRETE * G * T * (16.0 - 0.75 * 0.8);
    let columns_w = RHO_CONCRETE * G * 5.0 * SIDE * SIDE * H;
    let corners = RHO_CONCRETE * G * 4.0 * 0.25 * SIDE * SIDE * T / 2.0;
    let centre = RHO_CONCRETE * G * (2.0 / 3.0) * SIDE * SIDE * T / 2.0;
    assert!(
        close(total, slab_w + columns_w - corners - centre, TOL),
        "{total} contra {}",
        slab_w + columns_w - corners - centre
    );
}

// ------------------------------------------------------------------ ligações e invalidação

/// Pilar que nasce sobre a laje sem apoio declarado: a coincidência não liga.
#[test]
fn column_on_slab_without_declared_connection_is_diagnosed_not_connected() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let floor = build_floor(&host, true);
    // Remove os pilares nascentes da lista de apoios da laje.
    let supports: Vec<Value> = floor
        .columns
        .iter()
        .map(|(o, _)| *o)
        .zip(L_OUTLINE.iter())
        .map(|(id, c)| json!({"object_id":id,"point":{"x_m":c[0],"y_m":c[1]}}))
        .collect();
    edit(
        &host,
        json!({"edit":"edit_surfaces","command":{"action":"set_supports","object_id":floor.slab,"supports":supports}}),
    );
    let report = run(
        &host,
        LinearAnalysisOptions {
            surfaces: mesh(0.75),
            ..LinearAnalysisOptions::default()
        },
    );
    assert!(
        report
            .translation_warnings
            .iter()
            .filter(|w| w.code == "member_node_on_surface_without_connection")
            .count()
            >= 2,
        "{:#?}",
        report.translation_warnings
    );
    // Sem ligação o pilar com a ação fica solto: o motor indica o mecanismo e
    // nada é fechado nem aprovado.
    assert_ne!(report.status, "solved");
    assert_eq!(
        report.load_balance.as_ref().unwrap().status,
        "not_available"
    );
    assert!(report.load_balance.as_ref().unwrap().cases.is_empty());
}

/// Retirar a abertura ou um apoio muda a distribuição e invalida o livro.
#[test]
fn removing_an_opening_or_a_support_updates_the_distribution_and_invalidates_the_ledger() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let floor = build_floor(&host, true);
    let options = LinearAnalysisOptions {
        surfaces: mesh(0.75),
        loads: LoadModelOptions {
            area_loads: vec![AreaLoad {
                id: "uso".into(),
                case_id: "sobrecarga".into(),
                origin: "uso".into(),
                surface_id: floor.slab,
                pressure_pa: 2000.0,
                direction: [0.0, 0.0, -1.0],
                region: None,
            }],
            ..LoadModelOptions::default()
        },
        ..LinearAnalysisOptions::default()
    };
    let first = run(&host, options.clone());
    assert_eq!(first.status, "solved");
    let before = case_of(first.load_balance.as_ref().unwrap(), "sobrecarga").clone();
    assert!(host.last_load_balance().unwrap().unwrap().current);
    edit(
        &host,
        json!({"edit":"edit_surfaces","command":{"action":"set_openings","object_id":floor.slab,"openings":[]}}),
    );
    let stale = host.last_load_balance().unwrap().unwrap();
    assert!(!stale.current, "o livro anterior deixa de valer");
    let second = run(&host, options.clone());
    let after = case_of(second.load_balance.as_ref().unwrap(), "sobrecarga").clone();
    // A carga sobre a área da abertura passa a existir: + 2 kPa × 0,8 m².
    assert!(close(
        after.applied_force_n[2] - before.applied_force_n[2],
        -2000.0 * 0.8,
        TOL
    ));
    // Retirar o apoio de um pilar: a sua parcela vai aos outros.
    let project = host.read().unwrap();
    let base = find_node(&project, [6.0, 0.0, 0.0]);
    let state = prumo_domain::mechanics::state(&project).unwrap();
    let sup = state
        .supports
        .iter()
        .find(|s| s.spec.node_id == base)
        .unwrap()
        .id;
    let share_before = after
        .supports
        .iter()
        .find(|s| s.node == base.to_string())
        .unwrap()
        .share;
    assert!(share_before > 0.01);
    edit(
        &host,
        json!({"edit":"edit_mechanics","command":{"operation":"remove","id":sup}}),
    );
    assert!(!host.last_load_balance().unwrap().unwrap().current);
    let third = run(&host, options);
    assert_eq!(third.status, "solved");
    let ledger = third.load_balance.as_ref().unwrap();
    assert_eq!(ledger.status, "closed");
    let c = case_of(ledger, "sobrecarga");
    assert!(c.supports.iter().all(|s| s.node != base.to_string()));
    let total: f64 = c.supports.iter().map(|s| s.share).sum();
    assert!(close(total, 1.0, TOL));
}

// ------------------------------------------------------------------ domínio

#[test]
fn loads_outside_the_validity_domain_are_refused_with_code_and_entity() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let floor = build_floor(&host, true);
    let point = |id: &str, x: f64, y: f64| PointLoad {
        id: id.into(),
        case_id: "q".into(),
        origin: "ensaio".into(),
        target: PointTarget::Surface {
            surface_id: floor.slab,
            point: lp(x, y),
        },
        force_n: [0.0, 0.0, -1.0],
    };
    let cases: Vec<(LoadModelOptions, &str)> = vec![
        (
            LoadModelOptions {
                point_loads: vec![point("furo", 1.5, 1.4)],
                ..LoadModelOptions::default()
            },
            "load_on_opening",
        ),
        (
            LoadModelOptions {
                point_loads: vec![point("fora", 4.5, 4.5)],
                ..LoadModelOptions::default()
            },
            "load_outside_surface",
        ),
        (
            LoadModelOptions {
                point_loads: vec![PointLoad {
                    target: PointTarget::Surface {
                        surface_id: floor.wall,
                        point: lp(0.5, 0.5),
                    },
                    ..point("parede", 0.0, 0.0)
                }],
                ..LoadModelOptions::default()
            },
            "load_on_non_analytical_surface",
        ),
        (
            LoadModelOptions {
                point_loads: vec![PointLoad {
                    target: PointTarget::Member {
                        member_id: floor.columns[0].1,
                        distance_m: 3.5,
                        eccentricity_m: [0.0; 3],
                    },
                    ..point("barra", 0.0, 0.0)
                }],
                ..LoadModelOptions::default()
            },
            "load_outside_member",
        ),
        (
            LoadModelOptions {
                area_loads: vec![AreaLoad {
                    id: "regiao".into(),
                    case_id: "q".into(),
                    origin: "ensaio".into(),
                    surface_id: floor.slab,
                    pressure_pa: 1.0,
                    direction: [0.0, 0.0, -1.0],
                    region: Some(vec![lp(0.5, 0.5), lp(2.5, 0.5), lp(2.5, 2.5), lp(0.5, 2.5)]),
                }],
                ..LoadModelOptions::default()
            },
            "load_on_opening",
        ),
        (
            LoadModelOptions {
                wall_loads: vec![WallLoad {
                    id: "w".into(),
                    case_id: "q".into(),
                    wall_id: floor.wall,
                    target: WallTarget::Member {
                        member_id: floor.columns[0].1,
                    },
                }],
                ..LoadModelOptions::default()
            },
            "wall_not_on_target",
        ),
        (
            LoadModelOptions {
                trace: vec!["inexistente".into()],
                ..LoadModelOptions::default()
            },
            "trace_unknown_load",
        ),
        (
            LoadModelOptions {
                point_loads: vec![point("a b", 2.3, 2.1)],
                ..LoadModelOptions::default()
            },
            "invalid_load_request",
        ),
    ];
    for (loads, code) in cases {
        let report = run(
            &host,
            LinearAnalysisOptions {
                surfaces: mesh(0.75),
                loads,
                ..LinearAnalysisOptions::default()
            },
        );
        assert_eq!(report.status, "refused_by_translation", "{code}");
        assert!(
            report.translation_issues.iter().any(|i| i.code == code),
            "{code}: {:#?}",
            report.translation_issues
        );
        assert!(report.result.is_none() && report.load_balance.is_none());
    }
    let _ = (floor.upper, floor.action);
}

// ------------------------------------------------------------------ cliente

/// O cliente recalcula a partir da entrada também os casos das ações
/// transferidas: adulterações no último caso (rastreio) são recusadas.
#[test]
fn client_rechecks_transferred_and_traced_cases_from_the_input() {
    use prumo_solver::process::{self, WorkerError, WorkerLimits};
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    host.create("Contínua", prumo_domain::LengthUnit::Metre)
        .unwrap();
    let mat = material(&host, "Material de ensaio", RHO_CONCRETE);
    let sec = section(&host, SIDE, SIDE);
    let (_, m1, na, nb) = member(
        &host,
        "V1",
        "beam",
        coords([0.0; 3]),
        coords([4.0, 0.0, 0.0]),
        mat,
        sec,
    );
    let (_, _, _, nc) = member(
        &host,
        "V2",
        "beam",
        at_node(nb),
        coords([8.0, 0.0, 0.0]),
        mat,
        sec,
    );
    support(
        &host,
        na,
        conditions([true, true, true, true, false, false], None),
    );
    support(
        &host,
        nb,
        conditions([false, true, true, false, false, false], None),
    );
    support(
        &host,
        nc,
        conditions([false, true, true, false, false, false], None),
    );
    let options = LinearAnalysisOptions {
        loads: LoadModelOptions {
            self_weight: Some(SelfWeightOptions::default()),
            line_loads: vec![LineLoad {
                id: "parcial".into(),
                case_id: "sobrecarga".into(),
                origin: "uso".into(),
                target: LineTarget::Member {
                    member_id: m1,
                    start_m: 0.5,
                    end_m: 3.0,
                    eccentricity_m: [0.0, 0.1, 0.0],
                },
                start_n_per_m: [0.0, 0.0, -2000.0],
                end_n_per_m: [0.0, 0.0, -500.0],
            }],
            trace: vec!["parcial".into()],
            ..LoadModelOptions::default()
        },
        ..LinearAnalysisOptions::default()
    };
    let input = host.linear_analysis_input(&options).unwrap().input;
    assert_eq!(
        input.load_cases.len(),
        4,
        "acoes, peso_proprio, sobrecarga, rastreio"
    );
    let real = std::path::PathBuf::from(env!("CARGO_BIN_EXE_prumo-solver-worker"));
    assert!(
        process::run_worker(
            &real,
            &input,
            &AtomicBool::new(false),
            WorkerLimits::default()
        )
        .is_ok()
    );
    for (mode, expected) in [
        ("tamper_member_forces", "fluxo de forças"),
        ("tamper_last_reaction", "equilíbrio"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(if cfg!(windows) {
            format!("{mode}.exe")
        } else {
            mode.to_owned()
        });
        let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let source =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/fault_worker.rs");
        let status = std::process::Command::new(rustc)
            .args(["--edition", "2024"])
            .arg(source)
            .arg("-o")
            .arg(&path)
            .status()
            .unwrap();
        assert!(status.success());
        std::fs::write(dir.path().join("real_worker_path"), real.to_str().unwrap()).unwrap();
        match process::run_worker(
            &path,
            &input,
            &AtomicBool::new(false),
            WorkerLimits::default(),
        ) {
            Err(WorkerError::Protocol(message)) => {
                assert!(
                    message.to_lowercase().contains(expected),
                    "{mode}: {message}"
                );
            }
            other => panic!("{mode}: {other:?}"),
        }
    }
    // A carga parcial excêntrica tem resultante e momento exatos.
    let report = run(&host, options);
    let ledger = report.load_balance.as_ref().unwrap();
    assert_eq!(ledger.status, "closed", "{}", diagnose(ledger));
    let record = ledger.records.iter().find(|r| r.id == "parcial").unwrap();
    let f = (2000.0 + 500.0) / 2.0 * 2.5;
    assert!(close(-record.distributed_force_n[2], f, 1e-12));
    for k in 0..3 {
        assert!(
            (record.distributed_moment_nm[k] - record.declared_moment_nm[k]).abs()
                <= 1e-9 * f * 8.0
        );
    }
}

// ------------------------------------------------------------------ revisão independente

fn codes(report: &LinearAnalysisReport) -> Vec<String> {
    report
        .translation_issues
        .iter()
        .map(|i| i.code.clone())
        .collect()
}

fn near(a: [f64; 3], b: [f64; 3], tol: f64) -> bool {
    norm([a[0] - b[0], a[1] - b[1], a[2] - b[2]]) <= tol
}

/// A1: borda tributária com o primeiro nó da viga 0,9 mm depois do canto e
/// carga pontual a 0,5 mm do canto. Antes a faixa sem barra e a carga eram
/// perdidas e o livro fechava; agora a laje é recusada antes do cálculo.
#[test]
fn tributary_edge_gap_is_refused_instead_of_losing_load() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let t = build_tributary_with(&host, false, 0.0009, H);
    let loads = LoadModelOptions {
        self_weight: Some(SelfWeightOptions::default()),
        point_loads: vec![PointLoad {
            id: "maquina".into(),
            case_id: "equipamentos".into(),
            origin: "equipamento".into(),
            target: PointTarget::Surface {
                surface_id: t.slab,
                point: lp(0.0005, 0.0001),
            },
            force_n: [0.0, 0.0, -7000.0],
        }],
        tributary_surfaces: vec![t.slab],
        ..LoadModelOptions::default()
    };
    let report = run(
        &host,
        LinearAnalysisOptions {
            loads,
            ..LinearAnalysisOptions::default()
        },
    );
    assert_eq!(report.status, "refused_by_translation");
    assert!(
        codes(&report).contains(&"tributary_edge_not_covered".to_string()),
        "{:?}",
        codes(&report)
    );
    assert!(report.load_balance.is_none());
}

/// Baixo: viga de borda 1 m abaixo da laje tributária é recusada.
#[test]
fn tributary_beam_off_the_slab_plane_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let t = build_tributary_with(&host, false, 0.0, H - 1.0);
    let report = run(
        &host,
        LinearAnalysisOptions {
            loads: LoadModelOptions {
                tributary_surfaces: vec![t.slab],
                ..LoadModelOptions::default()
            },
            ..LinearAnalysisOptions::default()
        },
    );
    assert_eq!(report.status, "refused_by_translation");
    assert!(
        codes(&report).contains(&"tributary_member_off_slab_plane".to_string()),
        "{:?}",
        codes(&report)
    );
}

/// A2: repetições recusadas (laje tributária duas vezes; a mesma parede em
/// duas cargas, inclusive com alvos diferentes).
#[test]
fn repeated_tributary_surface_or_wall_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let t = build_tributary(&host, false);
    let report = run(
        &host,
        LinearAnalysisOptions {
            loads: LoadModelOptions {
                self_weight: Some(SelfWeightOptions::default()),
                tributary_surfaces: vec![t.slab, t.slab],
                ..LoadModelOptions::default()
            },
            ..LinearAnalysisOptions::default()
        },
    );
    assert_eq!(report.status, "refused_by_translation");
    assert!(codes(&report).contains(&"duplicate_tributary_surface".to_string()));

    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let floor = build_floor(&host, true);
    let mut loads = floor_loads(&floor);
    let mut again = loads.wall_loads[0].clone();
    again.id = "parede_de_novo".into();
    again.target = WallTarget::Member {
        member_id: floor.columns[0].1,
    };
    loads.wall_loads.push(again);
    let report = run(
        &host,
        LinearAnalysisOptions {
            surfaces: mesh(0.5),
            loads,
            ..LinearAnalysisOptions::default()
        },
    );
    assert_eq!(report.status, "refused_by_translation");
    assert!(
        codes(&report).contains(&"duplicate_wall_load".to_string()),
        "{:?}",
        codes(&report)
    );
}

/// Laje 4 × 4 m sobre quatro pilares de canto (apoios declarados).
fn corner_slab(host: &ProjectService, name: &str) -> (Uuid, Uuid, Uuid, Vec<Uuid>) {
    host.create(name, prumo_domain::LengthUnit::Metre).unwrap();
    let mat = material(host, "Concreto de ensaio", RHO_CONCRETE);
    let sec = section(host, SIDE, SIDE);
    let pts = [[0.0, 0.0], [4.0, 0.0], [4.0, 4.0], [0.0, 4.0]];
    let mut columns = Vec::new();
    for (k, c) in pts.iter().enumerate() {
        let (obj, _, base, _) = member(
            host,
            &format!("P{k}"),
            "column",
            coords([c[0], c[1], 0.0]),
            coords([c[0], c[1], H]),
            mat,
            sec,
        );
        support(host, base, fixed());
        columns.push(obj);
    }
    let surface = json!({"name":"Laje","role":"analytical_source","material_id":mat,
        "frame":{"origin_m":[0.0,0.0,H],"u":[1.0,0.0,0.0],"v":[0.0,1.0,0.0]},"kind":{"kind":"solid_slab"},
        "outline":pts.iter().map(|c| json!({"x_m":c[0],"y_m":c[1]})).collect::<Vec<_>>(),
        "openings":[],"thickness_m":T,"regions":[],
        "supports":columns.iter().zip(&pts).map(|(id, c)| json!({"object_id":id,"point":{"x_m":c[0],"y_m":c[1]}})).collect::<Vec<_>>(),
        "edge_conditions":[]});
    let project = edit(
        host,
        json!({"edit":"edit_surfaces","command":{"action":"create","surface":surface}}),
    );
    let slab = project
        .objects
        .iter()
        .find(|o| o.name == "Laje")
        .unwrap()
        .id;
    (slab, mat, sec, columns)
}

/// A3: pressão vertical numa parede analítica vertical (no plano da casca)
/// é recusada; pressão oblíqua na laje é transferida com aviso.
#[test]
fn area_load_in_the_shell_plane_is_refused_and_oblique_is_warned() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let (_, mat, _, _) = corner_slab(&host, "Parede analítica");
    let wall = json!({"name":"Parede","role":"analytical_source","material_id":mat,
        "frame":{"origin_m":[0.0,0.0,0.0],"u":[1.0,0.0,0.0],"v":[0.0,0.0,1.0]},"kind":{"kind":"panel"},
        "outline":[{"x_m":0.5,"y_m":0.5},{"x_m":3.5,"y_m":0.5},{"x_m":3.5,"y_m":2.5},{"x_m":0.5,"y_m":2.5}],
        "openings":[],"thickness_m":0.15,"regions":[],"supports":[],"edge_conditions":[]});
    let project = edit(
        &host,
        json!({"edit":"edit_surfaces","command":{"action":"create","surface":wall}}),
    );
    let wall = project
        .objects
        .iter()
        .find(|o| o.name == "Parede")
        .unwrap()
        .id;
    let area = |id: &str, surface: Uuid, direction: [f64; 3]| AreaLoad {
        id: id.into(),
        case_id: "sobrecarga".into(),
        origin: "uso".into(),
        surface_id: surface,
        pressure_pa: 2000.0,
        direction,
        region: None,
    };
    let report = run(
        &host,
        LinearAnalysisOptions {
            surfaces: mesh(1.0),
            loads: LoadModelOptions {
                area_loads: vec![area("na_parede", wall, [0.0, 0.0, -1.0])],
                ..LoadModelOptions::default()
            },
            ..LinearAnalysisOptions::default()
        },
    );
    assert_eq!(report.status, "refused_by_translation");
    let refusal = report
        .translation_issues
        .iter()
        .find(|i| i.code == "area_load_in_plane")
        .expect("pressão no plano recusada");
    assert_eq!(refusal.entity_ids, vec![wall]);

    // Outro projeto, sem a parede: pressão a 45° da normal da laje.
    let s = 0.5_f64.sqrt();
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let (slab, _, _, _) = corner_slab(&host, "Pressão oblíqua");
    let report = run(
        &host,
        LinearAnalysisOptions {
            surfaces: mesh(1.0),
            loads: LoadModelOptions {
                area_loads: vec![area("obliqua", slab, [s, 0.0, -s])],
                ..LoadModelOptions::default()
            },
            ..LinearAnalysisOptions::default()
        },
    );
    assert_eq!(report.status, "solved", "{:?}", codes(&report));
    assert!(
        report
            .translation_warnings
            .iter()
            .any(|w| w.code == "area_load_oblique")
    );
    let ledger = report.load_balance.as_ref().unwrap();
    assert_eq!(ledger.status, "closed", "{}", diagnose(ledger));
    let applied = case_of(ledger, "sobrecarga").applied_force_n;
    assert!(near(
        applied,
        [2000.0 * 16.0 * s, 0.0, -2000.0 * 16.0 * s],
        1e-6 * 32000.0
    ));
}

/// M1: peso próprio de treliça vai aos nós (q·L/2 em cada um); antes o motor
/// recusava a análise inteira (truss_transverse_load).
#[test]
fn truss_self_weight_goes_to_the_nodes_and_matches_statics() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    host.create("Treliça", prumo_domain::LengthUnit::Metre)
        .unwrap();
    let mat = material(&host, "Aço de ensaio", 7850.0);
    let sec = section(&host, 0.05, 0.05);
    let (_, ab, a, b) = member(
        &host,
        "AB",
        "truss_bar",
        coords([0.0, 0.0, 0.0]),
        coords([4.0, 0.0, 0.0]),
        mat,
        sec,
    );
    let (_, _, _, c) = member(
        &host,
        "AC",
        "truss_bar",
        at_node(a),
        coords([2.0, 0.0, 3.0]),
        mat,
        sec,
    );
    member(&host, "CB", "truss_bar", at_node(c), at_node(b), mat, sec);
    support(
        &host,
        a,
        conditions([true, true, true, false, false, false], None),
    );
    support(
        &host,
        b,
        conditions([false, true, true, false, false, false], None),
    );
    support(
        &host,
        c,
        conditions([false, true, false, false, false, false], None),
    );
    let report = run(
        &host,
        LinearAnalysisOptions {
            loads: LoadModelOptions {
                self_weight: Some(SelfWeightOptions::default()),
                trace: vec![],
                ..LoadModelOptions::default()
            },
            ..LinearAnalysisOptions::default()
        },
    );
    assert_eq!(report.status, "solved", "{:?}", codes(&report));
    let ledger = report.load_balance.as_ref().unwrap();
    assert_eq!(ledger.status, "closed", "{}", diagnose(ledger));
    // Estática à mão: W = ρ·g·A·L; R_B = Σ W·x_meio / 4.
    let q = 7850.0 * G * 0.05 * 0.05;
    let (w1, w2, w3) = (q * 4.0, q * 13.0_f64.sqrt(), q * 13.0_f64.sqrt());
    let rb = (w1 * 2.0 + w2 * 1.0 + w3 * 3.0) / 4.0;
    let ra = w1 + w2 + w3 - rb;
    assert!(close(reaction_z(&report, "peso_proprio", b), rb, TOL));
    assert!(close(reaction_z(&report, "peso_proprio", a), ra, TOL));
    let record = ledger
        .records
        .iter()
        .find(|r| r.origin == "peso_proprio")
        .unwrap();
    assert!(record.notes.iter().any(|n| n.contains("q·L/2")));
    let _ = ab;
}

/// M2: pilar de cima (outro objeto, não declarado como apoio) ligado pelo
/// nó de apoio também deduz a parte dentro da laje; escora inclinada no nó
/// de apoio não é deduzida e gera aviso com código e entidade.
#[test]
fn column_above_the_slab_is_deducted_and_inclined_strut_is_warned() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let (slab, mat, sec, _) = corner_slab(&host, "Pilar contínuo");
    let project = host.read().unwrap();
    let p0_top = find_node(&project, [0.0, 0.0, H]);
    let p2_top = find_node(&project, [4.0, 4.0, H]);
    member(
        &host,
        "P0 superior",
        "column",
        at_node(p0_top),
        coords([0.0, 0.0, 2.0 * H]),
        mat,
        sec,
    );
    let (_, strut, _, base) = member(
        &host,
        "Escora",
        "column",
        at_node(p2_top),
        coords([3.0, 3.0, 0.0]),
        mat,
        sec,
    );
    support(&host, base, fixed());
    let report = run(
        &host,
        LinearAnalysisOptions {
            surfaces: mesh(1.0),
            loads: LoadModelOptions {
                self_weight: Some(SelfWeightOptions::default()),
                ..LoadModelOptions::default()
            },
            ..LinearAnalysisOptions::default()
        },
    );
    assert_eq!(report.status, "solved", "{:?}", codes(&report));
    let warning = report
        .translation_warnings
        .iter()
        .find(|w| w.code == "overlap_not_deducted")
        .expect("escora inclinada avisada");
    assert!(warning.entity_ids.contains(&strut) && warning.entity_ids.contains(&slab));
    let ledger = report.load_balance.as_ref().unwrap();
    assert_eq!(ledger.status, "closed", "{}", diagnose(ledger));
    let total = -case_of(ledger, "peso_proprio").applied_force_n[2];
    let a = SIDE * SIDE;
    let expected = RHO_CONCRETE
        * G
        * (T * 16.0 + 5.0 * a * H + a * 11.0_f64.sqrt() - 5.0 * 0.25 * a * T / 2.0);
    assert!(close(total, expected, TOL), "{total} contra {expected}");
}

/// M3: caso autoequilibrado (pares opostos) fecha pela soma dos módulos;
/// caso sem carga tem estado `no_load`, nunca `closed`.
#[test]
fn self_equilibrated_case_closes_and_empty_case_is_not_closed() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    host.create("Autoequilibrado", prumo_domain::LengthUnit::Metre)
        .unwrap();
    let mat = material(&host, "Concreto de ensaio", RHO_CONCRETE);
    let sec = section(&host, SIDE, SIDE);
    let (_, beam, a, b) = member(
        &host,
        "V",
        "beam",
        coords([0.0, 0.0, 0.0]),
        coords([4.0, 0.0, 0.0]),
        mat,
        sec,
    );
    support(
        &host,
        a,
        conditions([true, true, true, true, false, false], None),
    );
    support(
        &host,
        b,
        conditions([false, true, true, false, false, false], None),
    );
    let pair = |id: &str, d: f64, fx: f64| PointLoad {
        id: id.into(),
        case_id: "par".into(),
        origin: "par".into(),
        target: PointTarget::Member {
            member_id: beam,
            distance_m: d,
            eccentricity_m: [0.0; 3],
        },
        force_n: [fx, 0.0, 0.0],
    };
    let report = run(
        &host,
        LinearAnalysisOptions {
            loads: LoadModelOptions {
                point_loads: vec![pair("tracao", 3.0, 5000.0), pair("oposta", 1.0, -5000.0)],
                ..LoadModelOptions::default()
            },
            ..LinearAnalysisOptions::default()
        },
    );
    assert_eq!(report.status, "solved", "{:?}", codes(&report));
    let ledger = report.load_balance.as_ref().unwrap();
    let par = case_of(ledger, "par");
    assert_eq!(par.status, "closed", "{}", diagnose(ledger));
    assert!(par.scale_force_n >= 10_000.0);
    assert!(norm(par.reactions_force_n) <= 1e-6 * 10_000.0);
    let acoes = case_of(ledger, "acoes");
    assert_eq!(acoes.status, "no_load");
    assert!(!acoes.passed);
    assert_eq!(ledger.status, "closed");

    let report = run(&host, LinearAnalysisOptions::default());
    assert_eq!(report.status, "solved");
    assert_eq!(report.load_balance.as_ref().unwrap().status, "no_load");
}

/// M4: ação nodal e mola num nó compartilhado entre o pilar do térreo e a
/// laje do piso 1. O nó pertence ao pavimento mais baixo dos componentes que
/// o tocam: a ação e a reação da mola ficam no térreo e o piso 1 transmite
/// abaixo só a ação da cobertura.
#[test]
fn action_and_spring_on_a_node_shared_between_storeys_belong_to_the_lower_one() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    build_floor(&host, true);
    let project = host.read().unwrap();
    let junction = find_node(&project, [6.0, 0.0, H]);
    edit(
        &host,
        json!({"edit":"add_nodal_action","action":{"name":"Ação no nó de ligação","application_node_id":junction,
        "force":{"values":[0.0,0.0,-10.0],"unit":"kilonewton"},"couple":{"values":[0,0,0],"unit":"newton_metre"},"frame":{"kind":"engineering"}}}),
    );
    support(&host, junction, conditions([false; 6], Some(5.0e4)));
    let report = run(
        &host,
        LinearAnalysisOptions {
            surfaces: mesh(0.5),
            ..LinearAnalysisOptions::default()
        },
    );
    assert_eq!(report.status, "solved", "{:?}", codes(&report));
    let ledger = report.load_balance.as_ref().unwrap();
    assert_eq!(ledger.status, "closed", "{}", diagnose(ledger));
    let spring = reaction_z(&report, "acoes", junction);
    assert!(spring.abs() > 1.0, "a mola participa: {spring}");
    let acoes = case_of(ledger, "acoes");
    let storey = |name: &str| acoes.storeys.iter().find(|s| s.name == name).unwrap();
    let (ground, first) = (storey("Térreo"), storey("Piso 1"));
    let roof = [2000.0, 0.0, -40_000.0];
    let node_action = [0.0, 0.0, -10_000.0];
    let tol = 1e-6 * acoes.scale_force_n;
    assert!(near(first.own_applied_force_n, roof, tol), "{first:?}");
    assert!(
        near(ground.own_applied_force_n, node_action, tol),
        "{ground:?}"
    );
    assert!(near(first.reactions_force_n, [0.0; 3], tol), "{first:?}");
    assert!(near(first.constraints_force_n, [0.0; 3], tol));
    assert!(
        near(first.transmitted_below_force_n, roof, tol),
        "{first:?}"
    );
    let all = [roof[0], 0.0, roof[2] + node_action[2]];
    assert!(
        near(ground.reactions_force_n, [-all[0], 0.0, -all[2]], tol),
        "{ground:?}"
    );
}

/// M8: trabalho de recorte estimado antes de executar e recusado acima do
/// limite; cancelamento consultado durante a tradução das cargas.
#[test]
fn load_work_above_the_limit_is_refused_and_translation_can_be_cancelled() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let (slab, _, _, _) = corner_slab(&host, "Trabalho");
    let region: Vec<LocalPoint> = (0..prumo_app::loads::MAX_REGION_VERTICES)
        .map(|k| {
            let t = std::f64::consts::TAU * k as f64 / prumo_app::loads::MAX_REGION_VERTICES as f64;
            lp(2.0 + t.cos(), 2.0 + t.sin())
        })
        .collect();
    let area_loads: Vec<AreaLoad> = (0..16)
        .map(|k| AreaLoad {
            id: format!("regiao_{k}"),
            case_id: "sobrecarga".into(),
            origin: "uso".into(),
            surface_id: slab,
            pressure_pa: 1000.0,
            direction: [0.0, 0.0, -1.0],
            region: Some(region.clone()),
        })
        .collect();
    let report = run(
        &host,
        LinearAnalysisOptions {
            surfaces: mesh(0.05),
            loads: LoadModelOptions {
                area_loads,
                ..LoadModelOptions::default()
            },
            ..LinearAnalysisOptions::default()
        },
    );
    assert_eq!(report.status, "refused_by_translation");
    assert!(
        codes(&report).contains(&"load_work_exceeded".to_string()),
        "{:?}",
        codes(&report)
    );

    // Cancelamento: modelo só de barras (a malha não consulta antes).
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    host.create("Cancelamento", prumo_domain::LengthUnit::Metre)
        .unwrap();
    let mat = material(&host, "Concreto de ensaio", RHO_CONCRETE);
    let sec = section(&host, SIDE, SIDE);
    let (_, _, a, _) = member(
        &host,
        "V",
        "beam",
        coords([0.0, 0.0, 0.0]),
        coords([4.0, 0.0, 0.0]),
        mat,
        sec,
    );
    support(&host, a, fixed());
    let project = host.read().unwrap();
    let options = LinearAnalysisOptions {
        loads: LoadModelOptions {
            self_weight: Some(SelfWeightOptions::default()),
            ..LoadModelOptions::default()
        },
        ..LinearAnalysisOptions::default()
    };
    let error =
        prumo_app::analysis::translate_with_cancel(&project, &options, &AtomicBool::new(true))
            .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("cancelada durante a tradução das cargas"),
        "{error}"
    );
}

/// Baixo: rastreio de uma dedução (identificador de 81 caracteres) e estado
/// e hash do livro no resumo persistido no grafo de dependências.
#[test]
fn deduction_can_be_traced_and_the_ledger_state_is_persisted() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    let t = build_tributary(&host, false);
    let deduction = format!("deducao:{}:{}", t.beams[0].1, t.slab);
    assert_eq!(deduction.len(), 81);
    let report = run(
        &host,
        LinearAnalysisOptions {
            loads: LoadModelOptions {
                self_weight: Some(SelfWeightOptions::default()),
                tributary_surfaces: vec![t.slab],
                trace: vec![deduction.clone()],
                ..LoadModelOptions::default()
            },
            ..LinearAnalysisOptions::default()
        },
    );
    assert_eq!(report.status, "solved", "{:?}", codes(&report));
    let ledger = report.load_balance.as_ref().unwrap();
    assert_eq!(ledger.status, "closed", "{}", diagnose(ledger));
    assert!(
        ledger
            .traces
            .iter()
            .any(|tr| tr.load_id == deduction && tr.closed)
    );
    let project = host.read().unwrap();
    let trace = project
        .dependencies
        .results
        .iter()
        .find(|r| Some(r.id) == report.record_id)
        .unwrap();
    let prumo_domain::dependencies::InspectionPayload::LinearAnalysis { load_balance, .. } =
        &trace.payload
    else {
        panic!("payload inesperado");
    };
    let stamp = load_balance.as_ref().expect("estado do livro persistido");
    assert_eq!(stamp.status, "closed");
    let hash = prumo_domain::canonical::hash_bytes(&serde_json::to_vec(ledger).unwrap());
    assert_eq!(stamp.sha256, hash);
}

/// A1 pelo ponto de entrada das ações resolvidas (contrato da PRU-031): a
/// resultante declarada que não bate com as cargas é recusada com código e
/// entidade; a que bate entra no caso pelo identificador e o livro usa a
/// declarada como aplicada.
#[test]
fn resolved_loads_are_checked_against_their_declared_resultant() {
    let directory = tempfile::tempdir().unwrap();
    let host = service(&directory);
    host.create("Ações resolvidas", prumo_domain::LengthUnit::Metre)
        .unwrap();
    let mat = material(&host, "Concreto de ensaio", RHO_CONCRETE);
    let sec = section(&host, SIDE, SIDE);
    let (_, beam, a, b) = member(
        &host,
        "V",
        "beam",
        coords([0.0, 0.0, 0.0]),
        coords([4.0, 0.0, 0.0]),
        mat,
        sec,
    );
    support(&host, a, fixed());
    let project = host.read().unwrap();
    let resolved = |declared_fz: f64| {
        let mut record = prumo_app::loads::new_record(
            "persistida".into(),
            "caso_31",
            "acao_persistida",
            "Ação persistida".into(),
            "barra",
            Some(beam),
        );
        record.source_ids = vec![beam];
        record.declared_force_n = [0.0, 0.0, declared_fz];
        // Ponto em x = 4 m (nó final).
        record.declared_moment_nm = [0.0, -4.0 * declared_fz, 0.0];
        prumo_app::loads::ResolvedLoad {
            record,
            loads: vec![(
                prumo_solver::Load::Nodal {
                    node: b.to_string(),
                    force_n: [0.0, 0.0, -7000.0],
                    moment_nm: [0.0; 3],
                },
                prumo_app::loads::Target::Member(beam.to_string()),
            )],
        }
    };
    let options = LinearAnalysisOptions::default();
    let wrong = prumo_app::analysis::translate_with_resolved_loads(
        &project,
        &options,
        vec![resolved(-7700.0)],
        &AtomicBool::new(false),
    )
    .unwrap();
    let issue = wrong
        .issues
        .iter()
        .find(|i| i.code == "load_distribution_mismatch")
        .expect("diferença declarada contra distribuída recusada");
    assert!(issue.entity_ids.contains(&beam));
    let right = prumo_app::analysis::translate_with_resolved_loads(
        &project,
        &options,
        vec![resolved(-7000.0)],
        &AtomicBool::new(false),
    )
    .unwrap();
    assert!(right.issues.is_empty(), "{:?}", right.issues);
    let case = right
        .input
        .load_cases
        .iter()
        .find(|c| c.id == "caso_31")
        .expect("caso criado pelo identificador");
    assert_eq!(case.loads.len(), 1);
}
