use prumo_app::{AccessMode, ProjectService};
use prumo_domain::{
    LengthUnit,
    model::ModelEdit,
    precalculation::{self, Freedom, MemberEnd, MemberRelease, NodeSupport, PrecalculationEdit},
    units::PointInput,
};
use serde_json::{Value, json};
use uuid::Uuid;

fn freedoms(value: [Value; 6]) -> [Freedom; 6] {
    serde_json::from_value(json!(value)).unwrap()
}

#[test]
fn frame_boundary_conditions_match_independent_portal_support_schedule() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("portal.prumo");
    let actor = "revisor";
    let service = ProjectService::open(&path, AccessMode::ReadWrite, actor).unwrap();
    let mut project = service
        .create("Pórtico de contraprova", LengthUnit::Metre)
        .unwrap();
    let initial_positions = [[0., 0., 0.], [0., 0., 3.], [5., 0., 3.], [5., 0., 0.]];
    for (i, values) in initial_positions.into_iter().enumerate() {
        project = service
            .edit_model(
                project.revision,
                ModelEdit::AddAnalyticalNode {
                    name: format!("Nó {}", i + 1),
                    position: PointInput {
                        values,
                        unit: LengthUnit::Metre,
                    },
                },
            )
            .unwrap();
    }
    let nodes: Vec<_> = project
        .model
        .analytical_nodes
        .iter()
        .map(|node| node.id)
        .collect();
    for (index, ends) in nodes.windows(2).enumerate() {
        project = service
            .edit_model(
                project.revision,
                ModelEdit::AddAnalyticalMember {
                    name: format!("Barra {}", index + 1),
                    start_node_id: ends[0],
                    end_node_id: ends[1],
                    local_y: [0., 1., 0.],
                },
            )
            .unwrap();
    }
    let beam = project.model.analytical_members[1].id;
    let left_id = Uuid::new_v4();
    let right_id = Uuid::new_v4();
    let release_id = Uuid::new_v4();
    let fixed = || json!({"kind": "fixed"});
    let free = || json!({"kind": "free"});
    let spring = |value| json!({"kind": "spring", "stiffness_si": value});
    let pinned_in_xz = || [fixed(), fixed(), fixed(), fixed(), free(), fixed()];
    let fixed_in_xyz = || std::array::from_fn(|_| fixed());
    let cases = [
        (
            "Articulado no plano XZ",
            pinned_in_xz(),
            pinned_in_xz(),
            pinned_in_xz(),
        ),
        ("Engastado", fixed_in_xyz(), fixed_in_xyz(), fixed_in_xyz()),
        (
            "Base direita elástica e ligação superior semirrígida",
            fixed_in_xyz(),
            [fixed(), fixed(), spring(2.4e6), fixed(), free(), fixed()],
            [fixed(), fixed(), fixed(), fixed(), spring(9.2e4), fixed()],
        ),
    ];
    let rotation_to_engineering = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
    for (justification, left, right, beam_end) in cases {
        let left_fixity = NodeSupport {
            id: left_id,
            node_id: nodes[0],
            rotation_to_engineering,
            freedoms: freedoms(left.clone()),
            justification: justification.into(),
        };
        let right_fixity = NodeSupport {
            id: right_id,
            node_id: nodes[3],
            rotation_to_engineering,
            freedoms: freedoms(right.clone()),
            justification: justification.into(),
        };
        let release = MemberRelease {
            id: release_id,
            member_id: beam,
            end: MemberEnd::Start,
            freedoms: freedoms(beam_end.clone()),
            justification: justification.into(),
        };
        for command in [
            PrecalculationEdit::PutSupport {
                support: left_fixity,
            },
            PrecalculationEdit::PutSupport {
                support: right_fixity,
            },
            PrecalculationEdit::PutRelease { release },
        ] {
            project = service
                .edit_model(project.revision, ModelEdit::EditPrecalculation { command })
                .unwrap();
        }
        let reopened = ProjectService::open(&path, AccessMode::ReadOnly, "conferente").unwrap();
        let envelope = reopened.precalculation_state().unwrap();
        assert_eq!(envelope["revision"], json!(project.revision));
        let active = &envelope["state"];
        assert_eq!(active["supports"][0]["node_id"], json!(nodes[0]));
        assert_eq!(active["supports"][0]["freedoms"], json!(left));
        assert_eq!(active["supports"][1]["node_id"], json!(nodes[3]));
        assert_eq!(active["supports"][1]["freedoms"], json!(right));
        assert_eq!(active["releases"][0]["member_id"], json!(beam));
        assert_eq!(active["releases"][0]["end"], json!("start"));
        assert_eq!(active["releases"][0]["freedoms"], json!(beam_end));
        assert_eq!(active["releases"][0]["justification"], json!(justification));
        assert_eq!(reopened.read().unwrap(), project);
        assert!(
            !precalculation::review(&project)
                .unwrap()
                .calculation_approved
        );
    }
    let contradictory = MemberRelease {
        id: Uuid::new_v4(),
        member_id: beam,
        end: MemberEnd::Start,
        freedoms: freedoms(fixed_in_xyz()),
        justification: "Outra hipótese para a mesma ponta".into(),
    };
    let error = service
        .edit_model(
            project.revision,
            ModelEdit::EditPrecalculation {
                command: PrecalculationEdit::PutRelease {
                    release: contradictory,
                },
            },
        )
        .unwrap_err();
    assert!(error.to_string().contains(&beam.to_string()));
    assert_eq!(service.read().unwrap(), project);
}
