use prumo_app::{AccessMode, ProjectService};
use prumo_domain::{
    Command, LengthUnit, Project,
    canonical::hash_bytes,
    catalogue::{CatalogEntry, CatalogPayload, CatalogSource, SectionShape},
    framing::{self, MemberKind},
    identity::SourceOrigin,
    model::{MaterialFamily, MaterialInput, ModelEdit},
    precalculation::{self, Calibration, DrawingMemberShape, PrecalculationEdit},
    transactions::TransactionRequest,
    units::{DensityInput, DensityUnit, PressureInput, PressureUnit},
};
use uuid::Uuid;

const SOURCE: &str = include_str!("../../prumo-domain/tests/fixtures/pru017-ezdxf-reference.dxf");

fn edit(command: PrecalculationEdit) -> ModelEdit {
    ModelEdit::EditPrecalculation { command }
}

fn assert_close(a: [f64; 3], b: [f64; 3]) {
    for (a, b) in a.into_iter().zip(b) {
        assert!((a - b).abs() <= 1e-12, "{a} != {b}");
    }
}

#[test]
fn reference_preserves_real_bytes_and_promotes_only_checked_traces_at_shifted_origin() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("referencia.prumo");
    let service = ProjectService::open(&path, AccessMode::ReadWrite, "projetista").unwrap();
    let base = service
        .create("Referência externa real", LengthUnit::Metre)
        .unwrap();
    let id = Uuid::new_v4();
    let calibration = Calibration {
        measured_a: 200.0,
        actual_a_m: 0.2,
        measured_b: 1000.0,
        actual_b_m: 1.0,
    };
    let import = |text: &str, expected_sha256| PrecalculationEdit::ImportDxf {
        id,
        label: "Planta da estrutura".into(),
        source_text: text.into(),
        expected_sha256,
        calibration: calibration.clone(),
        origin_m: [0.0; 3],
    };
    let prepared = service
        .preview_transaction(TransactionRequest::new(
            &base,
            vec![Command::EditModel {
                expected_revision: base.revision,
                edit: edit(import(SOURCE, None)),
            }],
        ))
        .unwrap();
    assert_eq!(service.read().unwrap(), base);
    drop(service);

    let service = ProjectService::open(&path, AccessMode::ReadWrite, "projetista").unwrap();
    let imported = service
        .apply_transaction(&prepared.plan_sha256)
        .unwrap()
        .project;
    let source_sha = hash_bytes(SOURCE.as_bytes());
    let state = precalculation::state(&imported).unwrap();
    assert!(imported.objects.is_empty());
    assert!(imported.model.analytical_members.is_empty());
    assert_eq!(
        state.dxf_records[&id].source_text.as_bytes(),
        SOURCE.as_bytes()
    );
    assert_eq!(state.dxf_records[&id].units.metres_per_unit, Some(0.001));
    assert!(state.dxf_records[&id].layers.iter().any(|layer| layer.off));
    assert_eq!(state.dxf_records[&id].omissions["CIRCLE"], 1);
    let mut view = state.drawings[0].clone();
    assert_eq!(view.sha256, source_sha);
    let mut forged = view.clone();
    forged.traces[0].b[1] += 5.0;
    assert!(
        service
            .edit_model(
                imported.revision,
                edit(PrecalculationEdit::PutDrawing {
                    reference: forged,
                    expected_sha256: Some(source_sha.clone()),
                }),
            )
            .is_err()
    );
    assert!(
        service
            .edit_model(
                imported.revision,
                edit(import(SOURCE, Some("0".repeat(64)))),
            )
            .is_err()
    );
    assert_eq!(service.read().unwrap(), imported);

    view.origin_m = [10.0, 20.0, 3.0];
    let shifted = service
        .edit_model(
            imported.revision,
            edit(PrecalculationEdit::PutDrawing {
                reference: view.clone(),
                expected_sha256: Some(source_sha.clone()),
            }),
        )
        .unwrap();

    let provision_material = |project: &Project| {
        service
            .edit_model(
                project.revision,
                ModelEdit::AddMaterial {
                    material: MaterialInput {
                        name: "Aço de ensaio".into(),
                        family: MaterialFamily::Steel,
                        elastic_modulus: PressureInput {
                            value: 200.0,
                            unit: PressureUnit::Gigapascal,
                        },
                        density: DensityInput {
                            value: 7850.0,
                            unit: DensityUnit::KilogramPerCubicMetre,
                        },
                        poisson_ratio: 0.3,
                    },
                },
            )
            .unwrap()
    };
    let with_material = provision_material(&shifted);
    let material_id = with_material.model.materials[0].id;
    let section_id = Uuid::new_v4();
    let with_section = service
        .edit_model(
            with_material.revision,
            ModelEdit::PutCatalogEntry {
                entry: CatalogEntry {
                    id: section_id,
                    revision: 1,
                    name: "Seção de ensaio".into(),
                    source: CatalogSource {
                        publisher: "Dados próprios de teste".into(),
                        reference: "DXF de ensaio".into(),
                        edition: "1".into(),
                        revision: "1".into(),
                        data_license: "Fixture própria".into(),
                        original_record: None,
                    },
                    applicability: vec![],
                    customization: None,
                    payload: CatalogPayload::Section {
                        shape: SectionShape::Rectangle {
                            width_m: 0.2,
                            height_m: 0.4,
                        },
                    },
                },
            },
        )
        .unwrap();

    let beam_id = Uuid::new_v4();
    let promote = |trace_id, member_id, shape, confirmed| {
        edit(PrecalculationEdit::PromoteDrawingMember {
            reference_id: id,
            trace_id,
            member_id,
            name: "Peça de ensaio".into(),
            shape,
            material_id,
            section_id,
            confirm_dimensions: confirmed,
        })
    };
    let beam_trace = &view.traces[0];
    assert!(beam_trace.visible);
    let hidden_trace = view.traces.iter().find(|trace| !trace.visible).unwrap();
    for (trace, confirmed) in [(beam_trace, false), (hidden_trace, true)] {
        assert!(
            service
                .edit_model(
                    with_section.revision,
                    promote(trace.id, beam_id, DrawingMemberShape::Beam {}, confirmed),
                )
                .is_err()
        );
    }
    assert_eq!(service.read().unwrap(), with_section);
    let with_beam = service
        .edit_model(
            with_section.revision,
            promote(beam_trace.id, beam_id, DrawingMemberShape::Beam {}, true),
        )
        .unwrap();

    let column_id = Uuid::new_v4();
    let column_trace = view.traces.iter().rfind(|trace| trace.visible).unwrap();
    let completed = service
        .edit_model(
            with_beam.revision,
            promote(
                column_trace.id,
                column_id,
                DrawingMemberShape::Column { height_m: 3.2 },
                true,
            ),
        )
        .unwrap();
    assert_eq!(completed.objects.len(), 2);
    assert_eq!(completed.model.analytical_members.len(), 2);
    assert_eq!(completed.model.links.len(), 2);
    assert!(completed.connections.is_empty());
    assert!(
        !precalculation::review(&completed)
            .unwrap()
            .calculation_approved
    );
    drop(service);

    let service = ProjectService::open(&path, AccessMode::ReadOnly, "conferência").unwrap();
    let restored = service.read().unwrap();
    assert_eq!(restored, completed);
    for (object_id, trace_id, kind, start, end) in [
        (
            beam_id,
            beam_trace.id,
            MemberKind::Beam,
            [12.0, 23.0, 3.0],
            [12.0, 23.2, 3.0],
        ),
        (
            column_id,
            column_trace.id,
            MemberKind::Column,
            [11.0, 21.0, 3.0],
            [11.0, 21.0, 6.2],
        ),
    ] {
        let object = restored
            .objects
            .iter()
            .find(|object| object.id == object_id)
            .unwrap();
        let framing = framing::metadata(object).unwrap().unwrap();
        assert_eq!(framing.input.kind, kind);
        assert_eq!(framing.input.sections[0].section_id, section_id);
        assert_eq!(object.material_id, Some(material_id));
        assert_close(object.start_m.as_array(), start);
        assert_close(object.end_m.as_array(), end);
        assert!(matches!(
            &restored.model.identities[&object_id].origin,
            SourceOrigin::Imported { reference, external_id, .. }
                if reference == &source_sha && external_id == &trace_id.to_string()
        ));
    }
    let retained = precalculation::state(&restored).unwrap();
    assert_eq!(retained.drawings[0], view);
    assert_eq!(
        retained.dxf_records[&id].source_text.as_bytes(),
        SOURCE.as_bytes()
    );
}
