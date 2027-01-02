//! PRU-046 a PRU-050 por um processo MCP real: laje sobre quatro pilares,
//! verificações gravadas pelo MCP conforme o esquema publicado e resultado
//! igual, byte a byte, ao do serviço da interface. Coeficientes fictícios.
use super::*;
use crate::access_tests::sdk_options;
use crate::analysis_tests::edit;
use crate::design_tests::{action, c, concrete, conforms};
use crate::modal_tests::calculation;
use prumo_app::design::DesignRequest;
use std::sync::atomic::AtomicBool;
use uuid::Uuid;

pub(crate) const SIDE: f64 = 4.0;
pub(crate) const HEIGHT: f64 = 3.0;

pub(crate) struct Floor {
    pub host: ProjectService,
    pub surface: Uuid,
    pub wall: Uuid,
    /// Barra analítica do montante axial em x = 10 m (PRU-050).
    pub post: Uuid,
    /// Barras analíticas da região do consolo e seus nós apoiados B e C.
    pub corbel: Vec<Uuid>,
    pub corbel_supports: Vec<Uuid>,
}

/// Laje 4 x 4 m, 0,20 m, sobre quatro pilares 0,3 x 0,3 m engastados.
pub(crate) fn floor(path: &Path) -> Floor {
    let host = ProjectService::open(path, AccessMode::ReadWrite, "ui").unwrap();
    let project = host.create("Laje MCP", LengthUnit::Metre).unwrap();
    let project = edit(
        &host,
        project.revision,
        json!({"edit":"add_material","material":{"name":"Concreto","family":"concrete",
        "elastic_modulus":{"value":30.0,"unit":"gigapascal"},"density":{"value":2500,"unit":"kilogram_per_cubic_metre"},"poisson_ratio":0.2}}),
    );
    let material = project.model.materials[0].id;
    let section = Uuid::new_v4();
    let mut project = edit(
        &host,
        project.revision,
        json!({"edit":"put_catalog_entry","entry":{"id":section,"revision":1,"name":"Pilar",
        "source":{"publisher":"Prumo ensaio","reference":"Dimensões independentes","edition":"1","revision":"1","data_license":"Dado original","original_record":null},
        "applicability":[],"customization":null,"payload":{"kind":"section","shape":{"kind":"rectangle","width_m":0.3,"height_m":0.3}}}}),
    );
    let corners = [[0.0, 0.0], [SIDE, 0.0], [SIDE, SIDE], [0.0, SIDE]];
    let point = |x: f64, y: f64, z: f64| json!({"point":"coordinates","position":{"values":[x,y,z],"unit":"metre"}});
    let mut columns = Vec::new();
    for (k, p) in corners.iter().enumerate() {
        let id = Uuid::new_v4();
        project = edit(
            &host,
            project.revision,
            json!({"edit":"edit_framing","command":{"operation":"put_member","id":id,"input":{
            "name":format!("P{}", k + 1),"kind":"column","path":{"kind":"straight","start":point(p[0],p[1],0.0),"end":point(p[0],p[1],HEIGHT)},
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
        project = edit(
            &host,
            project.revision,
            json!({"edit":"edit_mechanics","command":{"operation":"put_support","id":Uuid::new_v4(),"support":{
            "name":format!("Base P{}", k + 1),"node_id":base,"frame":{"kind":"engineering"},
            "conditions":[{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"}],
            "template":"fixed","justification":"Bloco de ensaio."}}}),
        );
        columns.push(id);
    }
    let surface = json!({"name":"Laje L1","role":"analytical_source","material_id":material,
        "frame":{"origin_m":[0.0,0.0,HEIGHT],"u":[1.0,0.0,0.0],"v":[0.0,1.0,0.0]},"kind":{"kind":"solid_slab"},
        "outline":corners.iter().map(|c| json!({"x_m":c[0],"y_m":c[1]})).collect::<Vec<_>>(),
        "openings":[],"thickness_m":0.2,"regions":[],
        "supports":columns.iter().zip(&corners).map(|(id, c)| json!({"object_id":id,"point":{"x_m":c[0],"y_m":c[1]}})).collect::<Vec<_>>(),
        "edge_conditions":[]});
    let project = edit(
        &host,
        project.revision,
        json!({"edit":"edit_surfaces","command":{"action":"create","surface":surface}}),
    );
    let surface = project
        .objects
        .iter()
        .find(|o| o.name == "Laje L1")
        .unwrap()
        .id;
    // Parede 3 x 3 m em y = 6 m sobre dois pilaretes engastados (PRU-049).
    let mut project = project;
    let mut supports = Vec::new();
    for (k, x) in [0.5, 2.5].iter().enumerate() {
        let id = Uuid::new_v4();
        project = edit(
            &host,
            project.revision,
            json!({"edit":"edit_framing","command":{"operation":"put_member","id":id,"input":{
            "name":format!("A{}", k + 1),"kind":"column","path":{"kind":"straight","start":point(*x,6.0,-HEIGHT),"end":point(*x,6.0,0.0)},
            "material_id":material,"sections":[{"fraction":0,"section_id":section}],"variation":"constant","alignment":"centroid",
            "eccentricity":{"values":[0,0,0],"unit":"metre"},"roll_degrees":0,"connections":[null,null]}}}),
        );
        let base = project
            .model
            .analytical_nodes
            .iter()
            .find(|n| n.position_m.as_array() == [*x, 6.0, -HEIGHT])
            .unwrap()
            .id;
        project = edit(
            &host,
            project.revision,
            json!({"edit":"edit_mechanics","command":{"operation":"put_support","id":Uuid::new_v4(),"support":{
            "name":format!("Base A{}", k + 1),"node_id":base,"frame":{"kind":"engineering"},
            "conditions":[{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"}],
            "template":"fixed","justification":"Bloco de ensaio."}}}),
        );
        supports.push(json!({"object_id":id,"point":{"x_m":x,"y_m":0.0}}));
    }
    let wall = json!({"name":"Parede P1","role":"analytical_source","material_id":material,
        "frame":{"origin_m":[0.0,6.0,0.0],"u":[1.0,0.0,0.0],"v":[0.0,0.0,1.0]},"kind":{"kind":"panel"},
        "outline":[{"x_m":0.0,"y_m":0.0},{"x_m":3.0,"y_m":0.0},{"x_m":3.0,"y_m":3.0},{"x_m":0.0,"y_m":3.0}],
        "openings":[],"thickness_m":0.2,"regions":[],"supports":supports,"edge_conditions":[]});
    let mut project = edit(
        &host,
        project.revision,
        json!({"edit":"edit_surfaces","command":{"action":"create","surface":wall}}),
    );
    // Montante do topo (10; 0; 3) à base (10; 0; 0).
    project = edit(
        &host,
        project.revision,
        json!({"edit":"edit_framing","command":{"operation":"put_member","id":Uuid::new_v4(),"input":{
        "name":"Montante","kind":"column","path":{"kind":"straight","start":point(10.0,0.0,HEIGHT),"end":point(10.0,0.0,0.0)},
        "material_id":material,"sections":[{"fraction":0,"section_id":section}],"variation":"constant","alignment":"centroid",
        "eccentricity":{"values":[0,0,0],"unit":"metre"},"roll_degrees":0,"connections":[null,null]}}}),
    );
    let post = project.model.analytical_members.last().unwrap().id;
    let base = project
        .model
        .analytical_nodes
        .iter()
        .find(|n| n.position_m.as_array() == [10.0, 0.0, 0.0])
        .unwrap()
        .id;
    // Barras da região do consolo, da base do montante a B (9,8; 0; 0) e a
    // C (9,8; 0; −0,4), finas e articuladas em torno de y nos apoios:
    // trabalham só por força normal e as reações entram na região como cargas.
    let thin = Uuid::new_v4();
    project = edit(
        &host,
        project.revision,
        json!({"edit":"put_catalog_entry","entry":{"id":thin,"revision":1,"name":"Barra fina",
        "source":{"publisher":"Prumo ensaio","reference":"Dimensões independentes","edition":"1","revision":"1","data_license":"Dado original","original_record":null},
        "applicability":[],"customization":null,"payload":{"kind":"section","shape":{"kind":"rectangle","width_m":0.015,"height_m":0.015}}}}),
    );
    let mut corbel = Vec::new();
    let mut ends = Vec::new();
    for end in [[9.8, 0.0, 0.0], [9.8, 0.0, -0.4]] {
        project = edit(
            &host,
            project.revision,
            json!({"edit":"edit_framing","command":{"operation":"put_member","id":Uuid::new_v4(),"input":{
            "name":"Consolo","kind":"beam","path":{"kind":"straight","start":{"point":"node","node_id":base},"end":point(end[0],end[1],end[2])},
            "material_id":material,"sections":[{"fraction":0,"section_id":thin}],"variation":"constant","alignment":"centroid",
            "eccentricity":{"values":[0,0,0],"unit":"metre"},"roll_degrees":0,"connections":[base,null]}}}),
        );
        let m = project.model.analytical_members.last().unwrap();
        corbel.push(m.id);
        ends.push(m.end_node_id);
    }
    for (node, rx) in [(ends[0], "fixed"), (ends[1], "free")] {
        project = edit(
            &host,
            project.revision,
            json!({"edit":"edit_mechanics","command":{"operation":"put_support","id":Uuid::new_v4(),"support":{
            "name":"Apoio do consolo","node_id":node,"frame":{"kind":"engineering"},
            "conditions":[{"kind":"fixed"},{"kind":"fixed"},{"kind":"fixed"},{"kind":rx},{"kind":"free"},{"kind":rx}],
            "template":"custom","justification":"Bloco de ensaio."}}}),
        );
    }
    let wall = project
        .objects
        .iter()
        .find(|o| o.name == "Parede P1")
        .unwrap()
        .id;
    Floor {
        host,
        surface,
        wall,
        post,
        corbel,
        corbel_supports: ends,
    }
}

/// Verificações de concreto sobre a laje, uma por issue já entregue.
pub(crate) fn slab_checks(
    f: &Floor,
    ids: &std::collections::BTreeMap<&str, Uuid>,
) -> Vec<(&'static str, Value)> {
    let layer = json!({"effective_depth_m":0.17,"provided":{"diameter_m":0.01,"spacing_m":0.1}});
    // Barra analítica do pilar P1 (canto na origem).
    let project = f.host.read().unwrap();
    let origin = project
        .model
        .analytical_nodes
        .iter()
        .find(|n| n.position_m.as_array() == [0.0, 0.0, 0.0])
        .unwrap()
        .id;
    let column = project
        .model
        .analytical_members
        .iter()
        .find(|m| m.start_node_id == origin)
        .unwrap()
        .id;
    vec![
        (
            "concrete_slab",
            json!({"concrete_id":ids["concrete"],"rule_id":ids["rule"],"surface_id":f.surface,"reinforcement_angle_deg":0.0,
            "layers":{"positive_z_x":layer,"positive_z_y":{"effective_depth_m":0.16},"negative_z_x":layer,"negative_z_y":layer},
            "strips":[{"name":"meio","start_m":[2.0, 0.0],"end_m":[2.0, SIDE],"edge_band_m":0.5,"opening_trimmer_m2":0.0}],
            "minimum_steel_ratio":c(0.0015),"maximum_spacing_m":c(0.2),"maximum_neutral_axis":c(0.45)}),
        ),
        (
            "punching",
            json!({"concrete_id":ids["concrete"],"rule_id":ids["rule"],"surface_id":f.surface,"member_id":column,"member_end":"end",
            "column_size_m":[0.3, 0.3],"face_effective_depth_m":0.17,
            "perimeters":[{"name":"u1","loaded_size_m":[0.3, 0.3],"distance_m":0.34,"effective_depth_m":0.17,"steel_ratio":0.008,"reinforced":true},
                {"name":"externo","loaded_size_m":[0.3, 0.3],"distance_m":1.0,"effective_depth_m":0.17,"steel_ratio":0.008}],
            "opening_reach_m":c(1.0),"moment_factor":[c(0.6), c(0.6)],
            "concrete":{"coefficient":c(0.13),"size_depth_m":c(0.2),"size_maximum":c(2.0),"ratio_maximum":c(0.02)},
            "strut_factor":c(0.3),
            "reinforcement":{"area_per_row_m2":5.0e-4,"radial_spacing_m":0.08,"angle_deg":90.0,"concrete_factor":c(0.75),"steel_factor":c(1.5),"maximum_stress_pa":c(300.0e6)}}),
        ),
        (
            "cracking",
            json!({"concrete_id":ids["concrete"],"rule_id":ids["service"],"sustained_rule_id":ids["service"],
            "target":{"kind":"slab_strip","surface_id":f.surface,"reinforcement_angle_deg":0.0,
                "strip":{"name":"meio","start_m":[2.0, 0.0],"end_m":[2.0, SIDE]},"positive_z":layer,"negative_z":layer},
            "creep_coefficient":c(2.0),"shrinkage_strain":c(3.0e-4),
            "width":{"c1":c(12.5),"c2":c(3.0),"c3":c(4.0),"c4":c(45.0),"bond":c(2.25),"region_diameters":c(7.5)},
            "width_limit_m":c(0.3e-3),"concrete_stress_factor":c(0.6),"steel_stress_factor":c(0.8)}),
        ),
        (
            "wall",
            json!({"concrete_id":ids["concrete"],"rule_id":ids["rule"],"surface_id":f.wall,
            "cuts":[{"name":"meia altura","start_m":[0.0, 1.5],"end_m":[3.0, 1.5],
                "bars":[{"position_m":0.1,"offset_m":0.06,"diameter_m":0.012},{"position_m":0.1,"offset_m":-0.06,"diameter_m":0.012},
                    {"position_m":2.9,"offset_m":0.06,"diameter_m":0.012},{"position_m":2.9,"offset_m":-0.06,"diameter_m":0.012}],
                "horizontal_steel_ratio":0.0025,"horizontal_diameter_m":0.008,"effective_height_m":c(3.0)}],
            "slenderness_limit":c(90.0),"local_second_order_limit":c(60.0),"cast_in_place_system":false,"shear_concrete_pa":c(0.5e6),
            "shear_length_factor":c(0.8),"strut_factor":c(0.5),"edge_stress_factor":c(0.2),"minimum_eccentricity_m":c(0.01),"maximum_bar_spacing_m":c(0.3)}),
        ),
        (
            "strut_tie",
            json!({"concrete_id":ids["concrete"],"rule_id":ids["rule"],
            "frame":{"origin_m":[10.0,0.0,0.0],"u":[1.0,0.0,0.0],"v":[0.0,0.0,1.0]},"thickness_m":0.3,
            "outline":[[-0.5,-0.8],[0.1,-0.8],[0.1,0.0],[-0.5,0.0]],"openings":[],
            "nodes":[{"name":"A","position_m":[0.0,0.0],"bearing_width_m":0.15},
                {"name":"B","position_m":[-0.2,0.0],"bearing_width_m":0.3,"support":{"kind":"pin"}},
                {"name":"C","position_m":[-0.2,-0.4],"bearing_width_m":0.3,"support":{"kind":"pin"}}],
            "members":[{"name":"AB","nodes":["A","B"],"role":"tie","steel_area_m2":4.0e-4,"bar_diameter_m":0.0125,"anchorage_m":[0.4,0.5]},
                {"name":"AC","nodes":["A","C"],"role":"strut","width_m":0.15,"shape":"bottle"}],
            "loads":[{"node":"A","source":{"kind":"member_end","member_id":f.post,"member_end":"end"}},
                {"node":"B","source":{"kind":"support","node_id":f.corbel_supports[0]}},
                {"node":"C","source":{"kind":"support","node_id":f.corbel_supports[1]}}],
            "region_members":f.corbel,
            "strut_factor_prismatic":c(0.85),"strut_factor_bottle":c(0.6),"node_factor_ccc":c(0.85),"node_factor_cct":c(0.72),
            "node_factor_ctt":c(0.6),"bond_strength_pa":c(2.5e6),"minimum_angle_deg":c(30.0),"balance_tolerance":c(0.01),
            "minimum_anchorage":[c(0.3),c(10.0),c(0.1)]}),
        ),
    ]
}

#[tokio::test]
async fn slab_checks_through_mcp_match_the_ui_service() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("laje.prumo");
    let f = floor(&path);
    let client = sdk_options(&path, &["--scopes", "read,model,calculation"], false).await;
    let tools = client.list_all_tools().await.unwrap();
    let schema = |tool: &str| {
        serde_json::to_value(&tools.iter().find(|t| t.name == tool).unwrap().input_schema).unwrap()
    };
    let edit_schema = schema("prumo.model.edit")["properties"]["edit"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["properties"]["edit"]["const"] == "edit_design_basis")
        .unwrap()["properties"]["command"]
        .clone();
    let ids: std::collections::BTreeMap<&str, Uuid> = ["load", "rule", "service", "concrete"]
        .map(|n| (n, Uuid::new_v4()))
        .into();
    let mut commands = vec![
        json!({"operation":"put_action","id":ids["load"],"action":action("Revestimento", "permanent_finish", "permanent", json!([{"area":{"surface_id":f.surface,"pressure_pa":5000.0,"direction":[0.0,0.0,-1.0]}},
            {"area":{"surface_id":f.wall,"pressure_pa":2000.0,"direction":[0.0,-1.0,0.0]}},
            {"member_point":{"member_id":f.post,"distance_m":0.0,"force_n":[0.0,0.0,-100.0e3]}}]))}),
        json!({"operation":"put_rule","id":ids["rule"],"rule":{"name":"ELU","kind":"ultimate_normal","permanent_grouping":"together",
            "permanent":[{"category":"permanent_finish","unfavourable":c(1.4),"favourable":c(1.0)}],"variable":[]}}),
        json!({"operation":"put_rule","id":ids["service"],"rule":{"name":"QP","kind":"service_quasi_permanent","permanent_grouping":"together",
            "permanent":[{"category":"permanent_finish","unfavourable":c(1.0),"favourable":c(1.0)}],"variable":[]}}),
        json!({"operation":"put_concrete","id":ids["concrete"],"concrete":concrete()}),
    ];
    for (kind, value) in slab_checks(&f, &ids) {
        commands.push(json!({"operation":"put_check","id":Uuid::new_v4(),"check":{"name":kind,"kind":{kind:value}}}));
    }
    for command in commands {
        assert!(conforms(&command, &edit_schema), "{command}");
        if command["operation"] == "put_check" {
            let mut extra = command.clone();
            let kind = extra["check"]["name"].as_str().unwrap().to_owned();
            extra["check"]["kind"][&kind]["path"] = json!("/tmp");
            assert!(!conforms(&extra, &edit_schema), "{kind}");
        }
        let revision = f.host.read().unwrap().revision;
        let answer = call(&client, "prumo.model.edit", json!({"expected_revision":revision,"edit":{"edit":"edit_design_basis","command":command}})).await;
        assert!(answer.is_object(), "{answer}");
    }
    let revision = f.host.read().unwrap().revision;
    let request = json!({"expected_revision":revision,"request":{"checks":{}}});
    assert!(conforms(&request, &schema("prumo.design.run")));
    let report = call(&client, "prumo.design.run", request).await;
    assert_eq!(report["status"], "solved", "{}", report["issues"]);
    assert_eq!(report["engineering_release"], false);
    let own = report["outcome"]["checks"]["checks"].as_array().unwrap();
    assert_eq!(own.len(), slab_checks(&f, &ids).len());
    let slab = own.iter().find(|c| c["name"] == "concrete_slab").unwrap();
    assert!(slab["state"].is_string(), "{slab}");
    assert!(
        slab["detail"]["slab"]["strips"][0]["faces"][1]["normal_integral_nm"]
            .as_f64()
            .unwrap()
            > 0.0
    );
    let punching = own.iter().find(|c| c["name"] == "punching").unwrap();
    assert!(
        punching["detail"]["punching"]["perimeters"][0]["geometry"]["edge_cut_m"]
            .as_f64()
            .unwrap()
            > 0.0
    );
    let cracking = own.iter().find(|c| c["name"] == "cracking").unwrap();
    assert!(
        cracking["detail"]["cracking"]["short_term"][1]["steel_pa"]
            .as_f64()
            .unwrap()
            > 0.0,
        "{cracking}"
    );
    let wall = own.iter().find(|c| c["name"] == "wall").unwrap();
    // Pressão de 2 kPa em 3 m de parede, 1,5 m acima do corte, fator 1,4;
    // malha padrão grossa, 5 %.
    let out_of_plane = wall["detail"]["wall"]["cuts"][0]["resultants"][0]["out_of_plane_shear_n"]
        .as_f64()
        .unwrap();
    assert!(
        (out_of_plane.abs() - 1.4 * 9000.0).abs() < 0.05 * 1.4 * 9000.0,
        "{wall}"
    );
    let strut = own.iter().find(|c| c["name"] == "strut_tie").unwrap();
    // Fator 1,4 sobre 100 kN: tirante 140·0,2/0,4 = 70 kN.
    let tie = strut["detail"]["strut_tie"]["combinations"][0]["forces_n"][0]
        .as_f64()
        .unwrap();
    assert!((tie - 70.0e3).abs() < 1e-6 * 70.0e3, "{strut}");
    // As reações analíticas de B e C entram como cargas e fecham o
    // equilíbrio: a verificação aprova.
    assert_eq!(strut["state"], "satisfies", "{strut}");
    let ui = calculation(&path);
    let ours = ui
        .run_design(
            f.host.read().unwrap().revision,
            DesignRequest::Checks(Box::default()),
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(
        serde_json::to_value(&ours.outcome).unwrap(),
        report["outcome"]
    );
}
