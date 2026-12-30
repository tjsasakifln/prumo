//! PRU-017: CAD, PDF and image references with checkable scale.
//!
//! Every file below is a FIXTURE generated inside the test (no third-party
//! drawing is copied). Expected coordinates, scales and differences are written
//! by hand from the fixture geometry, independently of the readers under test,
//! and compared with tolerances fixed here before any comparison.
use prumo_domain::catalogue::{CatalogEntry, CatalogPayload, CatalogSource, SectionShape};
use prumo_domain::dependencies::SourceKind;
use prumo_domain::framing::{FramingEdit, MemberPath};
use prumo_domain::identity::SourceOrigin;
use prumo_domain::layout::LayoutPoint;
use prumo_domain::model::*;
use prumo_domain::references::*;
use prumo_domain::units::{DensityInput, DensityUnit, PointInput, PressureInput, PressureUnit};
use prumo_domain::{ChangeRecord, LengthUnit, ModelState, PROJECT_SCHEMA_VERSION, Project};
use std::collections::BTreeMap;
use std::io::Write;
use uuid::Uuid;

/// Reading tolerance for reconstructed coordinates (metres or drawing units).
const EPS: f64 = 1e-9;

fn empty() -> Project {
    Project {
        schema_version: PROJECT_SCHEMA_VERSION,
        id: Uuid::new_v4(),
        name: "Referências fixture".into(),
        revision: 1,
        units: LengthUnit::Metre,
        objects: vec![],
        environments: vec![],
        networks: vec![],
        ports: vec![],
        connections: vec![],
        history: vec![ChangeRecord {
            revision: 1,
            actor: "ensaio".into(),
            operation: "create".into(),
            timestamp_unix_ms: 0,
        }],
        normative: Default::default(),
        model: Default::default(),
        dependencies: Default::default(),
        extensions: BTreeMap::new(),
    }
}

fn stamp(project: &mut Project) {
    project.revision += 1;
    project.history.push(ChangeRecord {
        revision: project.revision,
        actor: "ensaio".into(),
        operation: "edit_model".into(),
        timestamp_unix_ms: project.revision,
    });
    project.validate().unwrap();
}

fn apply(project: &mut Project, edit: ModelEdit) -> ModelChange {
    let change = apply_model_edit(project, edit, "ensaio").unwrap();
    stamp(project);
    change
}

fn try_ref(project: &mut Project, command: ReferenceEdit) -> Result<(), String> {
    let before = project.clone();
    match apply_model_edit(project, ModelEdit::EditReferences { command }, "ensaio") {
        Ok(_) => {
            stamp(project);
            Ok(())
        }
        Err(error) => {
            assert_eq!(*project, before, "a recusa não pode alterar o projeto");
            Err(error.to_string())
        }
    }
}

fn reference(project: &mut Project, command: ReferenceEdit) {
    try_ref(project, command).unwrap();
}

fn near(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{actual} != {expected} (tolerância {tolerance})"
    );
}

fn import(name: &str, bytes: &[u8]) -> ImportInput {
    ImportInput {
        name: name.into(),
        file_name: format!("{name}.fixture"),
        content_base64: encode_base64(bytes),
        unit: None,
        paper_scale_denominator: None,
        page: None,
        placement: None,
    }
}

fn import_ref(project: &mut Project, input: ImportInput) -> Uuid {
    let id = Uuid::new_v4();
    reference(
        project,
        ReferenceEdit::Import {
            id,
            reference: Box::new(input),
        },
    );
    id
}

// ---------- DXF fixtures ----------

fn group(out: &mut String, code: i32, value: impl std::fmt::Display) {
    out.push_str(&format!("{code}\n{value}\n"));
}
fn dxf(units: Option<i32>, layers: &[(&str, i32, i32)], blocks: &str, entities: &str) -> String {
    let mut s = String::new();
    group(&mut s, 999, "FIXTURE gerada pelo ensaio PRU-017");
    group(&mut s, 0, "SECTION");
    group(&mut s, 2, "HEADER");
    if let Some(units) = units {
        group(&mut s, 9, "$INSUNITS");
        group(&mut s, 70, units);
    }
    group(&mut s, 0, "ENDSEC");
    group(&mut s, 0, "SECTION");
    group(&mut s, 2, "TABLES");
    group(&mut s, 0, "TABLE");
    group(&mut s, 2, "LAYER");
    for (name, color, flags) in layers {
        group(&mut s, 0, "LAYER");
        group(&mut s, 2, name);
        group(&mut s, 70, flags);
        group(&mut s, 62, color);
    }
    group(&mut s, 0, "ENDTAB");
    group(&mut s, 0, "ENDSEC");
    group(&mut s, 0, "SECTION");
    group(&mut s, 2, "BLOCKS");
    s.push_str(blocks);
    group(&mut s, 0, "ENDSEC");
    group(&mut s, 0, "SECTION");
    group(&mut s, 2, "ENTITIES");
    s.push_str(entities);
    group(&mut s, 0, "ENDSEC");
    group(&mut s, 0, "EOF");
    s
}
fn line(layer: &str, a: [f64; 2], b: [f64; 2]) -> String {
    let mut s = String::new();
    group(&mut s, 0, "LINE");
    group(&mut s, 8, layer);
    group(&mut s, 10, a[0]);
    group(&mut s, 20, a[1]);
    group(&mut s, 11, b[0]);
    group(&mut s, 21, b[1]);
    s
}
fn lwpoly(layer: &str, points: &[[f64; 2]], closed: bool) -> String {
    let mut s = String::new();
    group(&mut s, 0, "LWPOLYLINE");
    group(&mut s, 8, layer);
    group(&mut s, 90, points.len());
    group(&mut s, 70, i32::from(closed));
    for p in points {
        group(&mut s, 10, p[0]);
        group(&mut s, 20, p[1]);
    }
    s
}
fn insert(layer: &str, name: &str, at: [f64; 2], scale: [f64; 2], rotation: f64) -> String {
    let mut s = String::new();
    group(&mut s, 0, "INSERT");
    group(&mut s, 8, layer);
    group(&mut s, 2, name);
    group(&mut s, 10, at[0]);
    group(&mut s, 20, at[1]);
    group(&mut s, 41, scale[0]);
    group(&mut s, 42, scale[1]);
    group(&mut s, 50, rotation);
    s
}
fn block(name: &str, base: [f64; 2], body: &str) -> String {
    let mut s = String::new();
    group(&mut s, 0, "BLOCK");
    group(&mut s, 2, name);
    group(&mut s, 10, base[0]);
    group(&mut s, 20, base[1]);
    s.push_str(body);
    group(&mut s, 0, "ENDBLK");
    s
}
fn dimension(layer: &str, a: [f64; 2], b: [f64; 2], measurement: f64, text: &str) -> String {
    let mut s = String::new();
    group(&mut s, 0, "DIMENSION");
    group(&mut s, 8, layer);
    group(&mut s, 70, 1);
    group(&mut s, 13, a[0]);
    group(&mut s, 23, a[1]);
    group(&mut s, 14, b[0]);
    group(&mut s, 24, b[1]);
    group(&mut s, 42, measurement);
    group(&mut s, 1, text);
    s
}

fn entity_points(inspection: &ReferenceInspection, index: usize) -> Vec<[f64; 2]> {
    inspection.entities[index].primitive.key_points()
}

#[test]
fn dxf_without_units_blocks_and_hidden_layers_are_traceable_and_need_an_explicit_choice() {
    // Block "COL" (unit square of 100 × 50 drawing units around its base point
    // (50, 25)) inside block "GRP", inserted with scale 2 and rotation 90°.
    let col = block(
        "COL",
        [50.0, 25.0],
        &lwpoly(
            "0",
            &[[0.0, 0.0], [100.0, 0.0], [100.0, 50.0], [0.0, 50.0]],
            true,
        ),
    );
    let grp = block(
        "GRP",
        [0.0, 0.0],
        &insert("0", "COL", [1000.0, 0.0], [1.0, 1.0], 0.0),
    );
    let entities = [
        line("EIXOS", [0.0, 0.0], [5000.0, 0.0]),
        line("DESLIGADA", [0.0, 100.0], [10.0, 100.0]),
        line("CONGELADA", [0.0, 200.0], [10.0, 200.0]),
        insert("PILARES", "GRP", [0.0, 0.0], [2.0, 2.0], 90.0),
    ]
    .concat();
    let text = dxf(
        None,
        &[
            ("EIXOS", 7, 0),
            ("DESLIGADA", -7, 0),
            ("CONGELADA", 7, 1),
            ("PILARES", 1, 0),
        ],
        &[col, grp].concat(),
        &entities,
    );
    let mut project = empty();
    let id = import_ref(&mut project, import("planta-sem-unidade", text.as_bytes()));
    assert!(project.objects.is_empty() && project.model.analytical_members.is_empty());
    let inspection = inspect(&project, id).unwrap();
    assert_eq!(inspection.status, "reference");
    assert!(!inspection.calculable && !inspection.engineering_release);
    assert!(matches!(
        inspection.native,
        NativeUnits::Missing { insunits: None }
    ));
    assert_eq!(inspection.scale, ScaleBasis::Unknown {});
    assert!(inspection.metres_per_unit.is_none());
    assert!(
        inspection
            .warnings
            .iter()
            .any(|w| w.contains("não declara unidade"))
    );
    let layer = |name: &str| {
        inspection
            .layers
            .iter()
            .find(|l| l.name == name)
            .unwrap()
            .clone()
    };
    assert!(!layer("DESLIGADA").visible && layer("DESLIGADA").source_off);
    assert!(!layer("CONGELADA").visible && layer("CONGELADA").source_frozen);
    assert!(layer("EIXOS").visible && layer("PILARES").visible);
    // Nested block: the inner layer "0" takes the INSERT layer; by hand:
    // corner (0,0) -> minus base (-50,-25) -> +(1000,0) = (950,-25) -> ×2 =
    // (1900,-50) -> rotate 90° = (50, 1900).
    let column = &inspection.entities[3];
    assert_eq!(column.layer, "PILARES");
    let points = entity_points(&inspection, 3);
    let expected = [
        [50.0, 1900.0],
        [50.0, 2100.0],
        [-50.0, 2100.0],
        [-50.0, 1900.0],
    ];
    for (p, e) in points.iter().zip(expected) {
        near(p[0], e[0], EPS);
        near(p[1], e[1], EPS);
    }
    // No unit is assumed: checks cannot be evaluated and conversion is refused.
    reference(
        &mut project,
        ReferenceEdit::SetChecks {
            reference_id: id,
            checks: vec![DimensionCheck {
                name: "Eixo A".into(),
                a: [0.0, 0.0],
                b: [5000.0, 0.0],
                length: LengthValue::metres(5.0),
            }],
        },
    );
    let checks = inspect(&project, id).unwrap().checks;
    assert_eq!(checks[0].status, CheckStatus::ScaleUnknown);
    // Wrong explicit choice (centimetre) is identifiable by the check.
    reference(
        &mut project,
        ReferenceEdit::SetUnit {
            reference_id: id,
            unit: DrawingUnit::Centimetre,
        },
    );
    let wrong = &inspect(&project, id).unwrap().checks[0];
    assert_eq!(wrong.status, CheckStatus::Diverges);
    near(wrong.measured_m.unwrap(), 50.0, EPS);
    near(wrong.relative_difference.unwrap(), 9.0, EPS);
    reference(
        &mut project,
        ReferenceEdit::SetUnit {
            reference_id: id,
            unit: DrawingUnit::Millimetre,
        },
    );
    let right = &inspect(&project, id).unwrap().checks[0];
    assert_eq!(right.status, CheckStatus::Agrees);
    near(right.measured_m.unwrap(), 5.0, EPS);
    // Hidden layers cannot be selected until switched on explicitly.
    let error = try_ref(
        &mut project,
        ReferenceEdit::Calibrate {
            reference_id: id,
            calibration: CalibrationInput {
                mode: CalibrationMode::Uniform,
                distances: vec![DistanceInput::Dimension {
                    entity: 1,
                    length: LengthValue::metres(1.0),
                }],
            },
        },
    )
    .unwrap_err();
    assert!(error.contains("DESLIGADA"), "{error}");
    reference(
        &mut project,
        ReferenceEdit::SetLayerVisibility {
            reference_id: id,
            layer: "DESLIGADA".into(),
            visible: true,
        },
    );
    assert!(inspect(&project, id).unwrap().entities[1].visible);
}

#[test]
fn recursive_or_too_deep_blocks_and_malformed_or_oversized_files_are_refused() {
    let mut project = empty();
    let refused = |project: &mut Project, bytes: &[u8]| {
        try_ref(
            project,
            ReferenceEdit::Import {
                id: Uuid::new_v4(),
                reference: Box::new(import("recusa", bytes)),
            },
        )
        .unwrap_err()
    };
    let recursive = dxf(
        Some(4),
        &[],
        &block(
            "A",
            [0.0, 0.0],
            &insert("0", "A", [0.0, 0.0], [1.0, 1.0], 0.0),
        ),
        &insert("0", "A", [0.0, 0.0], [1.0, 1.0], 0.0),
    );
    assert!(refused(&mut project, recursive.as_bytes()).contains("recursivo"));
    let mut blocks = block("B0", [0.0, 0.0], &line("0", [0.0, 0.0], [1.0, 0.0]));
    for i in 1..=9 {
        blocks.push_str(&block(
            &format!("B{i}"),
            [0.0, 0.0],
            &insert("0", &format!("B{}", i - 1), [0.0, 0.0], [1.0, 1.0], 0.0),
        ));
    }
    let deep = dxf(
        Some(4),
        &[],
        &blocks,
        &insert("0", "B9", [0.0, 0.0], [1.0, 1.0], 0.0),
    );
    assert!(refused(&mut project, deep.as_bytes()).contains("8 níveis"));
    let good = dxf(Some(4), &[], "", &line("0", [0.0, 0.0], [1.0, 0.0]));
    let truncated = good.strip_suffix("0\nEOF\n").unwrap();
    assert!(refused(&mut project, truncated.as_bytes()).contains("EOF"));
    let cut = &good[..good.len() - 8];
    assert!(refused(&mut project, cut.as_bytes()).contains("ENDSEC"));
    let odd = good.replacen("\n10\n0\n", "\n10\n", 1);
    assert!(refused(&mut project, odd.as_bytes()).contains("malformado"));
    let not_number = good.replace("11\n1\n", "11\nabc\n");
    assert!(refused(&mut project, not_number.as_bytes()).contains("Número inválido"));
    assert!(
        refused(
            &mut project,
            b"%PDF-1.7\n1 0 obj << /Type /Catalog >> garbage"
        )
        .contains("PDF")
    );
    assert!(refused(&mut project, &png_bytes(4, 4, &[255; 16])[..30]).contains("PNG"));
    assert!(refused(&mut project, b"texto qualquer").contains("não reconhecido"));
    // Size limit is checked on the decoded length before parsing.
    let mut big = good.clone().into_bytes();
    big.resize(MAX_SOURCE_BYTES + 1, b'\n');
    assert!(refused(&mut project, &big).contains("excede o limite"));
    // Decompression above the fixed budget is refused (40 MiB of zeros).
    let zeros = vec![0u8; 40 * 1024 * 1024];
    let bomb = pdf_document(
        &[(b"<< /Length 0 >>".to_vec(), Some(zlib(&zeros)), true)],
        b"",
    );
    let message = refused(&mut project, &bomb);
    assert!(
        message.contains("descompressão") || message.contains("excede"),
        "{message}"
    );
    // Encrypted PDF.
    let encrypted = pdf_document(
        &[(b"q Q".to_vec(), None, false)],
        b"/Encrypt << /Filter /Standard >>",
    );
    assert!(refused(&mut project, &encrypted).contains("criptografado"));
    assert!(state(&project).unwrap().references.is_empty());
}

#[test]
fn dxf_dimension_text_that_disagrees_with_geometry_is_reported() {
    // A dimension annotated 4000 over 5000 drawing units: the drawing was
    // stretched or the cota overwritten.
    let text = dxf(
        Some(4),
        &[("COTAS", 7, 0)],
        "",
        &[
            dimension("COTAS", [0.0, 0.0], [5000.0, 0.0], 5000.0, "4000"),
            dimension("COTAS", [0.0, 0.0], [0.0, 3000.0], 3000.0, "<>"),
        ]
        .concat(),
    );
    let mut project = empty();
    let id = import_ref(&mut project, import("cotas", text.as_bytes()));
    let inspection = inspect(&project, id).unwrap();
    assert!(matches!(
        inspection.native,
        NativeUnits::Declared {
            unit: DrawingUnit::Millimetre,
            insunits: 4
        }
    ));
    let checks: Vec<_> = inspection
        .checks
        .iter()
        .filter(|c| c.source == "dxf_dimension")
        .collect();
    assert_eq!(checks.len(), 2);
    assert_eq!(checks[0].status, CheckStatus::Diverges);
    near(checks[0].relative_difference.unwrap(), 0.25, EPS);
    assert_eq!(checks[1].status, CheckStatus::Agrees);
    near(checks[1].stated_m.unwrap(), 3.0, EPS);
    // Calibrating by the trusted cota (entity 1 = 3,00 m) gives 0,001 m/unit.
    reference(
        &mut project,
        ReferenceEdit::Calibrate {
            reference_id: id,
            calibration: CalibrationInput {
                mode: CalibrationMode::Uniform,
                distances: vec![DistanceInput::Dimension {
                    entity: 1,
                    length: LengthValue {
                        value: 300.0,
                        unit: LengthUnit::Centimetre,
                    },
                }],
            },
        },
    );
    let inspection = inspect(&project, id).unwrap();
    let scale = inspection.metres_per_unit.unwrap();
    near(scale[0], 0.001, 1e-15);
    assert!(
        inspection
            .warnings
            .iter()
            .any(|w| w.contains("única distância"))
    );
}

// ---------- PDF fixtures ----------

fn zlib(data: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

/// PDF fixture object: dictionary, stream data and compressed flag.
type PdfObject = (Vec<u8>, Option<Vec<u8>>, bool);

/// FIXTURE: minimal one-page PDF. `objects[0]` is the page content; extra
/// objects follow as (dictionary, stream data, compressed flag).
fn pdf_document(contents: &[PdfObject], trailer_extra: &[u8]) -> Vec<u8> {
    pdf_with(contents, b"", b"", trailer_extra)
}

fn pdf_with(
    contents: &[PdfObject],
    resources: &[u8],
    catalog_extra: &[u8],
    trailer_extra: &[u8],
) -> Vec<u8> {
    let mut objects: Vec<Vec<u8>> = Vec::new();
    objects.push(
        [
            b"<< /Type /Catalog /Pages 2 0 R ".as_slice(),
            catalog_extra,
            b" >>",
        ]
        .concat(),
    );
    objects.push(b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec());
    objects.push(
        [
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 842 595] /Contents 4 0 R /Resources << "
                .as_slice(),
            resources,
            b" >> >>",
        ]
        .concat(),
    );
    for (index, (body, stream, compressed)) in contents.iter().enumerate() {
        if index == 0 {
            let (data, filter) = match stream {
                Some(raw) if *compressed => (raw.clone(), " /Filter /FlateDecode"),
                Some(raw) => (raw.clone(), ""),
                None if *compressed => (zlib(body), " /Filter /FlateDecode"),
                None => (body.clone(), ""),
            };
            let mut object = format!("<< /Length {}{filter} >>\nstream\n", data.len()).into_bytes();
            object.extend(data);
            object.extend(b"\nendstream");
            objects.push(object);
        } else {
            let mut object = body.clone();
            if let Some(data) = stream {
                object.extend(b"\nstream\n");
                object.extend(data);
                object.extend(b"\nendstream");
            }
            objects.push(object);
        }
    }
    let mut out = b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".to_vec();
    let mut offsets = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend(format!("{} 0 obj\n", i + 1).into_bytes());
        out.extend(object);
        out.extend(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).into_bytes());
    for offset in offsets {
        out.extend(format!("{offset:010} 00000 n \n").into_bytes());
    }
    out.extend(format!("trailer\n<< /Size {} /Root 1 0 R ", objects.len() + 1).into_bytes());
    out.extend(trailer_extra);
    out.extend(format!(" >>\nstartxref\n{xref}\n%%EOF\n").into_bytes());
    out
}

#[test]
fn vector_pdf_reads_paths_forms_and_layers_and_keeps_a_known_distance_at_1_to_50() {
    // 100 mm on paper = 283.46456692913387 pt. At 1:50 it is 5,000 m.
    let paper = 100.0 / 25.4 * 72.0;
    let content = format!(
        "q 1 0 0 1 50 50 cm 0 0 m {paper} 0 l S Q\n\
         /OC /oc1 BDC 0 0 m 0 100 l S EMC\n\
         10 10 100 50 re f\n\
         q /Fm1 Do Q\n\
         BT /F1 12 Tf (Texto) Tj ET\n"
    );
    let form = zlib(b"0 0 m 10 0 l 10 10 20 10 30 0 c S");
    let bytes = pdf_with(
        &[
            (content.into_bytes(), None, true),
            (format!("<< /Type /XObject /Subtype /Form /BBox [0 0 100 100] /Matrix [2 0 0 2 300 300] /Filter /FlateDecode /Length {} >>", form.len()).into_bytes(), Some(form), false),
            (b"<< /Type /OCG /Name (Oculta) >>".to_vec(), None, false),
        ],
        b"/XObject << /Fm1 5 0 R >> /Properties << /oc1 6 0 R >>",
        b"/OCProperties << /OCGs [6 0 R] /D << /OFF [6 0 R] >> >>",
        b"",
    );
    let mut project = empty();
    let mut input = import("planta-vetorial", &bytes);
    input.paper_scale_denominator = Some(50.0);
    let id = import_ref(&mut project, input);
    let inspection = inspect(&project, id).unwrap();
    assert!(matches!(
        inspection.native,
        NativeUnits::PdfPoint {
            page: 1,
            page_count: 1
        }
    ));
    assert_eq!(inspection.counts.get("line"), Some(&2));
    assert_eq!(inspection.counts.get("polyline"), Some(&2));
    let hidden = inspection
        .layers
        .iter()
        .find(|l| l.name == "Oculta")
        .unwrap();
    assert!(!hidden.visible && hidden.source_off && hidden.entities == 1);
    assert!(inspection.warnings.iter().any(|w| w.contains("texto")));
    // Known distance before import: 5,000 m. After import, through the reader,
    // the scale and the placement: the same 5,000 m.
    let first = &inspection.entities[0];
    let world = first.world_m.as_ref().unwrap();
    near(world[0][0], 50.0 * PDF_POINT_M * 50.0, EPS);
    let length = ((world[1][0] - world[0][0]).powi(2) + (world[1][1] - world[0][1]).powi(2)).sqrt();
    near(length, 5.0, EPS);
    // The form line goes from (300,300) to (320,300) on the page: 20 pt.
    let form_points = &inspection.entities[3].primitive.key_points();
    near(form_points[0][0], 300.0, EPS);
    near(form_points[1][0], 320.0, EPS);
    assert_eq!(
        form_points.len(),
        10,
        "curva Bézier discretizada em 8 trechos"
    );
}

fn png_bytes(width: u32, height: u32, gray: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Grayscale);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(gray).unwrap();
    }
    out
}

/// FIXTURE raster: white sheet with a horizontal line (rows 10-12, columns
/// 10-90) and a vertical line (columns 20-21, rows 5-45) on 100 × 50 px.
fn sketch() -> Vec<u8> {
    let (w, h) = (100usize, 50usize);
    let mut gray = vec![255u8; w * h];
    for y in 10..=12 {
        for x in 10..=90 {
            gray[y * w + x] = 0;
        }
    }
    for y in 5..=45 {
        for x in 20..=21 {
            gray[y * w + x] = 0;
        }
    }
    gray
}

#[test]
fn raster_pdf_vectorisation_is_a_proposal_until_accepted() {
    let gray = sketch();
    let image = zlib(&gray);
    let bytes = pdf_with(
        &[
            (b"q 200 0 0 100 0 0 cm /Im1 Do Q".to_vec(), None, false),
            (format!("<< /Type /XObject /Subtype /Image /Width 100 /Height 50 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /FlateDecode /Length {} >>", image.len()).into_bytes(), Some(image), false),
        ],
        b"/XObject << /Im1 5 0 R >>",
        b"",
        b"",
    );
    let mut project = empty();
    let id = import_ref(&mut project, import("croqui-raster", &bytes));
    let inspection = inspect(&project, id).unwrap();
    assert_eq!(inspection.counts.get("image"), Some(&1));
    let before = project.clone();
    let report = vectorize(&project, id, VectorizeOptions::default()).unwrap();
    assert_eq!(project, before, "a proposta não altera o projeto");
    assert!(!report.applied);
    assert_eq!(report.proposals.len(), 2);
    let horizontal = report
        .proposals
        .iter()
        .find(|p| p.direction == TraceDirection::Horizontal)
        .unwrap();
    // By hand: band rows 10-12 → centre y = 11.5 px; x from 10 to 91 px.
    // Page: 2 pt per pixel; y up: 100 − 2 × 11.5 = 77 pt.
    near(horizontal.a[0], 20.0, EPS);
    near(horizontal.b[0], 182.0, EPS);
    near(horizontal.a[1], 77.0, EPS);
    assert_eq!(horizontal.thickness_px, 3);
    assert!(horizontal.confidence > 0.99 && horizontal.geometric_difference_px == 0.0);
    assert!(
        horizontal.length_m.is_none(),
        "sem escala não há medida em metros"
    );
    // Explicit acceptance creates reference traces, still not structure.
    reference(
        &mut project,
        ReferenceEdit::AcceptTraces {
            reference_id: id,
            traces: report
                .proposals
                .iter()
                .map(|p| TraceInput {
                    a: p.a,
                    b: p.b,
                    confidence: p.confidence,
                    geometric_difference_px: p.geometric_difference_px,
                })
                .collect(),
        },
    );
    let inspection = inspect(&project, id).unwrap();
    assert_eq!(inspection.entities.len(), 3);
    assert_eq!(inspection.entities[1].layer, TRACE_LAYER);
    assert!(project.objects.is_empty() && project.model.analytical_members.is_empty());
}

#[test]
fn distorted_image_is_identified_by_dimension_checks_and_affine_calibration() {
    // FIXTURE: a square room of 8 m × 8 m scanned at 400 × 200 px (Y squashed).
    let (w, h) = (400u32, 200u32);
    let mut gray = vec![255u8; (w * h) as usize];
    for x in 0..w as usize {
        gray[100 * w as usize + x] = 0;
    }
    let bytes = png_bytes(w, h, &gray);
    let mut project = empty();
    let id = import_ref(&mut project, import("imagem-deformada", &bytes));
    let inspection = inspect(&project, id).unwrap();
    assert!(matches!(
        inspection.native,
        NativeUnits::Pixel {
            width: 400,
            height: 200
        }
    ));
    assert_eq!(inspection.scale, ScaleBasis::Unknown {});
    let horizontal = DistanceInput::Points {
        a: [0.0, 100.0],
        b: [400.0, 100.0],
        length: LengthValue::metres(8.0),
    };
    let vertical = DistanceInput::Points {
        a: [200.0, 0.0],
        b: [200.0, 200.0],
        length: LengthValue::metres(8.0),
    };
    reference(
        &mut project,
        ReferenceEdit::SetChecks {
            reference_id: id,
            checks: vec![DimensionCheck {
                name: "Parede lateral".into(),
                a: [200.0, 0.0],
                b: [200.0, 200.0],
                length: LengthValue::metres(8.0),
            }],
        },
    );
    // Uniform calibration on the horizontal wall only: the lateral wall measures
    // 4 m against 8 m, a 50 % difference that the check reports.
    reference(
        &mut project,
        ReferenceEdit::Calibrate {
            reference_id: id,
            calibration: CalibrationInput {
                mode: CalibrationMode::Uniform,
                distances: vec![horizontal.clone()],
            },
        },
    );
    let check = &inspect(&project, id).unwrap().checks[0];
    assert_eq!(check.status, CheckStatus::Diverges);
    near(check.measured_m.unwrap(), 4.0, EPS);
    near(check.relative_difference.unwrap(), 0.5, EPS);
    // Uniform with both distances: divergence reported, never averaged silently.
    let preview = calibration_preview(
        &project,
        id,
        &CalibrationInput {
            mode: CalibrationMode::Uniform,
            distances: vec![horizontal.clone(), vertical.clone()],
        },
    )
    .unwrap();
    near(preview.report.anisotropy.unwrap(), 0.5, EPS);
    assert!(preview.report.warnings[0].contains("imagem distorcida"));
    // Affine: sx = 0,02 m/px and sy = 0,04 m/px; the check then agrees.
    let affine = CalibrationInput {
        mode: CalibrationMode::Affine,
        distances: vec![horizontal, vertical],
    };
    let preview = calibration_preview(&project, id, &affine).unwrap();
    near(preview.report.scale_x_m_per_unit, 0.02, 1e-15);
    near(preview.report.scale_y_m_per_unit, 0.04, 1e-15);
    near(preview.report.independence.unwrap(), 1.0, EPS);
    assert_eq!(preview.checks_before[0].status, CheckStatus::Diverges);
    assert_eq!(preview.checks_after[0].status, CheckStatus::Agrees);
    reference(
        &mut project,
        ReferenceEdit::Calibrate {
            reference_id: id,
            calibration: affine,
        },
    );
    let inspection = inspect(&project, id).unwrap();
    assert_eq!(inspection.checks[0].status, CheckStatus::Agrees);
    assert!(
        inspection
            .warnings
            .iter()
            .any(|w| w.contains("distorcidos"))
    );
    // Two parallel distances are not independent.
    let error = try_ref(
        &mut project,
        ReferenceEdit::Calibrate {
            reference_id: id,
            calibration: CalibrationInput {
                mode: CalibrationMode::Affine,
                distances: vec![
                    DistanceInput::Points {
                        a: [0.0, 0.0],
                        b: [100.0, 0.0],
                        length: LengthValue::metres(2.0),
                    },
                    DistanceInput::Points {
                        a: [0.0, 50.0],
                        b: [300.0, 50.0],
                        length: LengthValue::metres(6.0),
                    },
                ],
            },
        },
    )
    .unwrap_err();
    assert!(error.contains("não são independentes"), "{error}");
}

#[test]
fn moving_a_reference_keeps_original_coordinates_and_a_traceable_origin() {
    let text = dxf(Some(6), &[], "", &line("0", [1.0, 1.0], [4.0, 5.0]));
    let mut project = empty();
    let id = import_ref(&mut project, import("movel", text.as_bytes()));
    let original = inspect(&project, id).unwrap();
    reference(
        &mut project,
        ReferenceEdit::Place {
            reference_id: id,
            placement: PlacementInput {
                anchor: [1.0, 1.0],
                origin: PointInput {
                    values: [100.0, 200.0, 3.0],
                    unit: LengthUnit::Metre,
                },
                rotation_degrees: 0.0,
            },
        },
    );
    reference(
        &mut project,
        ReferenceEdit::Move {
            reference_id: id,
            translation: PointInput {
                values: [1000.0, 0.0, 0.0],
                unit: LengthUnit::Millimetre,
            },
            rotation_degrees: 90.0,
        },
    );
    let moved = inspect(&project, id).unwrap();
    assert_eq!(moved.original.sha256, original.original.sha256);
    assert_eq!(
        moved.entities[0].primitive, original.entities[0].primitive,
        "coordenadas originais intactas"
    );
    assert_eq!(
        moved
            .history
            .iter()
            .map(|e| e.operation.as_str())
            .collect::<Vec<_>>(),
        ["import", "place", "move"]
    );
    // By hand: (4,5) − anchor (1,1) = (3,4); rotated 90° = (−4, 3); + (101, 200, 3).
    let world = moved.entities[0].world_m.as_ref().unwrap();
    for (p, e) in world.iter().zip([[101.0, 200.0, 3.0], [97.0, 203.0, 3.0]]) {
        for k in 0..3 {
            near(p[k], e[k], EPS);
        }
    }
    let length = ((world[1][0] - world[0][0]).powi(2) + (world[1][1] - world[0][1]).powi(2)).sqrt();
    near(length, 5.0, EPS);
    let after = to_world(&state(&project).unwrap().references[0], [1.0, 1.0]).unwrap();
    near(after[0], 101.0, EPS);
}

fn structural_setup() -> (Project, Uuid, Uuid) {
    let mut project = empty();
    apply(
        &mut project,
        ModelEdit::AddMaterial {
            material: MaterialInput {
                name: "Concreto fixture".into(),
                family: MaterialFamily::Concrete,
                elastic_modulus: PressureInput {
                    value: 25.0,
                    unit: PressureUnit::Gigapascal,
                },
                density: DensityInput {
                    value: 2500.0,
                    unit: DensityUnit::KilogramPerCubicMetre,
                },
                poisson_ratio: 0.2,
            },
        },
    );
    let material = project.model.materials[0].id;
    let section = Uuid::new_v4();
    apply(
        &mut project,
        ModelEdit::PutCatalogEntry {
            entry: CatalogEntry {
                id: section,
                revision: 1,
                name: "Seção fixture 20x40".into(),
                source: CatalogSource {
                    publisher: "Prumo ensaio".into(),
                    reference: "Dimensões originais da fixture".into(),
                    edition: "1".into(),
                    revision: "1".into(),
                    data_license: "Fixture original".into(),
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
    );
    (project, material, section)
}

/// FIXTURE plan in millimetres: two columns, two beam faces and a slab outline.
fn plan() -> String {
    dxf(
        Some(4),
        &[("PILARES", 1, 0), ("VIGAS", 2, 0), ("LAJE", 3, 0)],
        "",
        &[
            lwpoly(
                "PILARES",
                &[[0.0, 0.0], [200.0, 0.0], [200.0, 400.0], [0.0, 400.0]],
                true,
            ),
            lwpoly(
                "PILARES",
                &[
                    [5000.0, 0.0],
                    [5400.0, 0.0],
                    [5400.0, 200.0],
                    [5000.0, 200.0],
                ],
                true,
            ),
            line("VIGAS", [200.0, 50.0], [5000.0, 50.0]),
            line("VIGAS", [200.0, 250.0], [5000.0, 250.0]),
            lwpoly(
                "LAJE",
                &[[0.0, 0.0], [0.0, 4000.0], [5400.0, 4000.0], [5400.0, 0.0]],
                true,
            ),
        ]
        .concat(),
    )
}

#[test]
fn imported_trace_never_becomes_an_approved_beam_without_explicit_conversion() {
    let (mut project, material, section) = structural_setup();
    let mut input = import("planta", plan().as_bytes());
    input.placement = None;
    let id = import_ref(&mut project, input);
    assert!(project.objects.is_empty());
    assert!(
        project.model.analytical_members.is_empty() && project.model.analytical_nodes.is_empty()
    );
    let index = prumo_domain::canonical::source_index_unchecked(&project).unwrap();
    assert!(
        index
            .keys()
            .any(|k| k.kind == SourceKind::DrawingReference && k.id == id)
    );
    assert!(!index.keys().any(|k| k.kind == SourceKind::Physical));
    // Conversion without the reviewed preview is refused.
    let conversion = ConversionInput {
        material_id: material,
        items: vec![ConversionItem::Beam {
            name: "V1".into(),
            entities: vec![2, 3],
            section_id: section,
            elevation_offset: LengthValue::metres(0.0),
        }],
        accept_dimensional_differences: false,
    };
    let error = try_ref(
        &mut project,
        ReferenceEdit::Convert {
            id: Uuid::new_v4(),
            reference_id: id,
            conversion: conversion.clone(),
            preview_sha256: "0".repeat(64),
        },
    )
    .unwrap_err();
    assert!(error.contains("prévia vigente"), "{error}");
    // A preview made before a layer change is stale.
    let preview = conversion_preview(&project, id, &conversion).unwrap();
    reference(
        &mut project,
        ReferenceEdit::SetLayerVisibility {
            reference_id: id,
            layer: "LAJE".into(),
            visible: false,
        },
    );
    let error = try_ref(
        &mut project,
        ReferenceEdit::Convert {
            id: Uuid::new_v4(),
            reference_id: id,
            conversion,
            preview_sha256: preview.preview_sha256,
        },
    )
    .unwrap_err();
    assert!(error.contains("prévia vigente"), "{error}");
    assert!(project.objects.is_empty());
}

#[test]
fn positive_conversion_creates_editable_columns_beam_and_slab_with_traced_origin() {
    let (mut project, material, section) = structural_setup();
    let mut input = import("planta", plan().as_bytes());
    input.placement = Some(PlacementInput {
        anchor: [0.0, 0.0],
        origin: PointInput {
            values: [10.0, 20.0, 3.0],
            unit: LengthUnit::Metre,
        },
        rotation_degrees: 0.0,
    });
    let id = import_ref(&mut project, input);
    let sha = inspect(&project, id).unwrap().original.sha256;
    let conversion = ConversionInput {
        material_id: material,
        items: vec![
            ConversionItem::Column {
                name: "P1".into(),
                entity: 0,
                section_id: section,
                base_offset: LengthValue::metres(-3.0),
                height: LengthValue::metres(3.0),
            },
            ConversionItem::Column {
                name: "P2".into(),
                entity: 1,
                section_id: section,
                base_offset: LengthValue::metres(-3.0),
                height: LengthValue::metres(3.0),
            },
            ConversionItem::Beam {
                name: "V1".into(),
                entities: vec![2, 3],
                section_id: section,
                elevation_offset: LengthValue::metres(0.0),
            },
            ConversionItem::Slab {
                name: "L1".into(),
                entity: 4,
                thickness: LengthValue {
                    value: 12.0,
                    unit: LengthUnit::Centimetre,
                },
                elevation_offset: LengthValue::metres(0.0),
            },
        ],
        accept_dimensional_differences: false,
    };
    let preview = conversion_preview(&project, id, &conversion).unwrap();
    assert_eq!(preview.resulting_state, "modelled_not_calculated");
    assert_eq!(preview.divergent_checks, 0);
    // By hand: P1 centre (10,1 ; 20,2), base 0, top 3; width 0,2 along X → roll 0.
    let p1 = &preview.items[0];
    for (a, e) in p1.start_m.unwrap().iter().zip([10.1, 20.2, 0.0]) {
        near(*a, e, EPS);
    }
    near(p1.end_m.unwrap()[2], 3.0, EPS);
    near(p1.roll_degrees.unwrap(), 0.0, EPS);
    // P2 drawn 0,4 along X: the 0,2 width lies along Y → roll 90°.
    near(preview.items[1].roll_degrees.unwrap(), 90.0, EPS);
    // V1: faces at y = 50 and 250 mm → axis y = 20,15 m, x from 10,2 to 15,0; width 0,2.
    let v1 = &preview.items[2];
    near(v1.start_m.unwrap()[0], 10.2, EPS);
    near(v1.start_m.unwrap()[1], 20.15, EPS);
    near(v1.end_m.unwrap()[0], 15.0, EPS);
    near(v1.length_m.unwrap(), 4.8, EPS);
    near(v1.checks[0].drawn_m, 0.2, EPS);
    // L1: 5,4 m × 4,0 m = 21,6 m², drawn clockwise and reoriented.
    near(preview.items[3].area_m2.unwrap(), 21.6, 1e-9);
    assert!(preview.items[3].notes[0].contains("horário"));
    let conversion_id = Uuid::new_v4();
    let change = apply_model_edit(
        &mut project,
        ModelEdit::EditReferences {
            command: ReferenceEdit::Convert {
                id: conversion_id,
                reference_id: id,
                conversion: conversion.clone(),
                preview_sha256: preview.preview_sha256.clone(),
            },
        },
        "ensaio",
    )
    .unwrap();
    stamp(&mut project);
    assert!(change.created_ids.contains(&conversion_id));
    assert_eq!(project.objects.len(), 4);
    let record = &state(&project).unwrap().references[0].conversions[0];
    assert_eq!(record.items.len(), 4);
    assert_eq!(record.reference_sha256, sha);
    for item in &record.items {
        let object = project
            .objects
            .iter()
            .find(|o| o.id == item.object_id)
            .unwrap();
        assert_eq!(object.state, ModelState::Modelled);
        let SourceOrigin::Imported {
            system,
            reference,
            external_id,
        } = &project.model.identities[&item.object_id].origin
        else {
            panic!("origem rastreada ausente");
        };
        assert_eq!(system, REFERENCES_KEY);
        assert!(reference.contains(&sha[..16]));
        assert!(external_id.starts_with(&id.to_string()));
    }
    let beam_id = record.items[2].object_id;
    assert!(
        project.model.identities[&beam_id].origin
            == SourceOrigin::Imported {
                system: REFERENCES_KEY.into(),
                reference: format!("planta sha256:{}", &sha[..16]),
                external_id: format!("{id}#e2,e3"),
            }
    );
    let framing = prumo_domain::framing::inspect(&project, beam_id).unwrap();
    assert!(!framing.engineering_release, "peça modelada, não calculada");
    near(framing.record.analytical_path_length_m, 4.8, EPS);
    // The converted beam is an ordinary editable parametric piece.
    let mut edited = framing.record.input.clone();
    edited.name = "V1 editada".into();
    edited.path = MemberPath::Straight {
        start: LayoutPoint::Coordinates {
            position: PointInput {
                values: [10.2, 20.15, 3.0],
                unit: LengthUnit::Metre,
            },
        },
        end: LayoutPoint::Coordinates {
            position: PointInput {
                values: [16.0, 20.15, 3.0],
                unit: LengthUnit::Metre,
            },
        },
    };
    apply(
        &mut project,
        ModelEdit::EditFraming {
            command: FramingEdit::PutMember {
                id: beam_id,
                input: Box::new(edited),
            },
        },
    );
    near(
        prumo_domain::framing::inspect(&project, beam_id)
            .unwrap()
            .record
            .analytical_path_length_m,
        5.8,
        EPS,
    );
    let slab = prumo_domain::surfaces::inspect(&project, record.items[3].object_id).unwrap();
    near(slab.surface.thickness_m, 0.12, EPS);
    // A divergent section needs explicit acceptance.
    let wide = Uuid::new_v4();
    let mut entry = prumo_domain::catalogue::project_catalogue(&project)
        .unwrap()
        .latest(section)
        .unwrap()
        .clone();
    entry.id = wide;
    entry.revision = 1;
    entry.name = "Seção 30x60".into();
    entry.payload = CatalogPayload::Section {
        shape: SectionShape::Rectangle {
            width_m: 0.3,
            height_m: 0.6,
        },
    };
    apply(&mut project, ModelEdit::PutCatalogEntry { entry });
    let mismatch = ConversionInput {
        material_id: material,
        items: vec![ConversionItem::Column {
            name: "P1b".into(),
            entity: 0,
            section_id: wide,
            base_offset: LengthValue::metres(0.0),
            height: LengthValue::metres(3.0),
        }],
        accept_dimensional_differences: false,
    };
    let preview = conversion_preview(&project, id, &mismatch).unwrap();
    assert_eq!(preview.divergent_checks, 2);
    let error = try_ref(
        &mut project,
        ReferenceEdit::Convert {
            id: Uuid::new_v4(),
            reference_id: id,
            conversion: mismatch,
            preview_sha256: preview.preview_sha256,
        },
    )
    .unwrap_err();
    assert!(error.contains("diferem da seção"), "{error}");
}

#[test]
fn changing_scale_invalidates_the_reference_source_and_removal_retires_it() {
    let text = dxf(None, &[], "", &line("0", [0.0, 0.0], [1.0, 0.0]));
    let mut project = empty();
    let id = import_ref(&mut project, import("fonte", text.as_bytes()));
    let key = |project: &Project| {
        prumo_domain::canonical::source_index_unchecked(project)
            .unwrap()
            .into_iter()
            .find(|(k, _)| k.kind == SourceKind::DrawingReference && k.id == id)
            .map(|(_, v)| v)
    };
    let before = key(&project).unwrap();
    reference(
        &mut project,
        ReferenceEdit::SetUnit {
            reference_id: id,
            unit: DrawingUnit::Metre,
        },
    );
    assert_ne!(key(&project).unwrap(), before);
    // Units cannot be chosen when the file declares them.
    let declared = dxf(Some(4), &[], "", &line("0", [0.0, 0.0], [1.0, 0.0]));
    let other = import_ref(&mut project, import("declarada", declared.as_bytes()));
    assert!(
        try_ref(
            &mut project,
            ReferenceEdit::SetUnit {
                reference_id: other,
                unit: DrawingUnit::Metre
            }
        )
        .unwrap_err()
        .contains("calibração")
    );
    reference(&mut project, ReferenceEdit::Remove { reference_id: id });
    assert!(key(&project).is_none());
    assert_eq!(
        project.model.identities[&id].retired_revision,
        Some(project.revision)
    );
}

#[test]
fn raster_traces_convert_to_a_beam_after_calibration() {
    let mut project = structural_setup().0;
    let (material, section) = {
        let state = prumo_domain::catalogue::project_catalogue(&project).unwrap();
        (
            project.model.materials[0].id,
            *state.entries.keys().next().unwrap(),
        )
    };
    let id = import_ref(
        &mut project,
        import("croqui", &png_bytes(100, 50, &sketch())),
    );
    let report = vectorize(&project, id, VectorizeOptions::default()).unwrap();
    let horizontal = report
        .proposals
        .iter()
        .find(|p| p.direction == TraceDirection::Horizontal)
        .unwrap()
        .clone();
    reference(
        &mut project,
        ReferenceEdit::AcceptTraces {
            reference_id: id,
            traces: vec![TraceInput {
                a: horizontal.a,
                b: horizontal.b,
                confidence: horizontal.confidence,
                geometric_difference_px: horizontal.geometric_difference_px,
            }],
        },
    );
    // 81 px of trace represent 4,05 m: 0,05 m/px.
    reference(
        &mut project,
        ReferenceEdit::Calibrate {
            reference_id: id,
            calibration: CalibrationInput {
                mode: CalibrationMode::Uniform,
                distances: vec![DistanceInput::Points {
                    a: [0.0, 0.0],
                    b: [100.0, 0.0],
                    length: LengthValue::metres(5.0),
                }],
            },
        },
    );
    let conversion = ConversionInput {
        material_id: material,
        items: vec![ConversionItem::Beam {
            name: "V croqui".into(),
            entities: vec![1],
            section_id: section,
            elevation_offset: LengthValue::metres(0.0),
        }],
        accept_dimensional_differences: false,
    };
    let preview = conversion_preview(&project, id, &conversion).unwrap();
    near(preview.items[0].length_m.unwrap(), 81.0 * 0.05, EPS);
    reference(
        &mut project,
        ReferenceEdit::Convert {
            id: Uuid::new_v4(),
            reference_id: id,
            conversion,
            preview_sha256: preview.preview_sha256,
        },
    );
    assert_eq!(project.objects.len(), 1);
}

// ---------- Hostile inputs found by the independent review ----------

/// Imports `bytes` in a worker thread and fails instead of hanging when the
/// reader does not finish within `seconds` (debug build).
fn import_within(seconds: u64, bytes: Vec<u8>) -> Result<ReferenceInspection, String> {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut project = empty();
        let id = Uuid::new_v4();
        let outcome = try_ref(
            &mut project,
            ReferenceEdit::Import {
                id,
                reference: Box::new(import("hostil", &bytes)),
            },
        )
        .map(|()| inspect(&project, id).unwrap());
        let _ = sender.send(outcome);
    });
    receiver
        .recv_timeout(std::time::Duration::from_secs(seconds))
        .expect("o leitor deve terminar sem custo exponencial")
}

#[test]
fn nested_pdf_arrays_of_integers_are_read_in_linear_time() {
    // `[1 0 [1 0 [...]]]` 60 levels deep: each "1 0" looks like the start of
    // an indirect reference. A recursive lookahead would cost 2^60 steps.
    let depth = 60;
    let nested = format!("{}{}", "[1 0 ".repeat(depth), "]".repeat(depth));
    let bytes = pdf_with(
        &[
            (b"0 0 m 10 0 l S".to_vec(), None, false),
            (nested.into_bytes(), None, false),
        ],
        b"",
        b"",
        b"",
    );
    let inspection = import_within(20, bytes).unwrap();
    assert_eq!(inspection.counts.get("line"), Some(&1), "{inspection:?}");
}

#[test]
fn dxf_insert_fan_out_is_refused_by_the_expansion_limit() {
    // Six levels of 20 inserts each, within the depth limit: 20^6 = 64 million
    // visits of an empty leaf block from a file of a few kilobytes. Nothing is
    // emitted, so the entity limit alone never stops the expansion.
    let mut blocks = block("F0", [0.0, 0.0], "");
    for level in 1..=6 {
        let mut body = String::new();
        for i in 0..20 {
            body.push_str(&insert(
                "0",
                &format!("F{}", level - 1),
                [f64::from(i), 0.0],
                [1.0, 1.0],
                0.0,
            ));
        }
        blocks.push_str(&block(&format!("F{level}"), [0.0, 0.0], &body));
    }
    let bomb = dxf(
        Some(4),
        &[],
        &blocks,
        &insert("0", "F6", [0.0, 0.0], [1.0, 1.0], 0.0),
    );
    assert!(bomb.len() < 64 * 1024);
    let error = import_within(30, bomb.into_bytes()).unwrap_err();
    assert!(error.contains("Expansão de blocos excede"), "{error}");
}

#[test]
fn repeated_image_drawing_decodes_once_and_total_pixels_are_bounded() {
    // FIXTURE: two distinct 3000 × 3000 gray images (9 Mpx each, 18 Mpx in
    // total, above the 16 Mpx decoding limit; 18 MiB decompressed, within
    // the 32 MiB budget).
    let side = 3000usize;
    let image = |shade: u8| {
        let data = zlib(&vec![shade; side * side]);
        (
            format!("<< /Type /XObject /Subtype /Image /Width {side} /Height {side} /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /FlateDecode /Length {} >>", data.len()).into_bytes(),
            Some(data),
            false,
        )
    };
    // The same image drawn 200 times: decoded once, no pixel warning.
    let repeated = "q 100 0 0 100 0 0 cm /Im1 Do Q\n".repeat(200);
    let once = pdf_with(
        &[(repeated.into_bytes(), None, false), image(255)],
        b"/XObject << /Im1 5 0 R >>",
        b"",
        b"",
    );
    let inspection = import_within(60, once).unwrap();
    assert!(
        !inspection
            .warnings
            .iter()
            .any(|w| w.contains("decodificados")),
        "{:?}",
        inspection.warnings
    );
    // Two distinct images exceed the total: the second is registered without
    // decoding and the limit is reported.
    let both = pdf_with(
        &[
            (
                b"q 100 0 0 100 0 0 cm /Im1 Do Q q 100 0 0 100 200 0 cm /Im2 Do Q".to_vec(),
                None,
                false,
            ),
            image(255),
            image(0),
        ],
        b"/XObject << /Im1 5 0 R /Im2 6 0 R >>",
        b"",
        b"",
    );
    let inspection = import_within(60, both).unwrap();
    assert!(
        inspection
            .warnings
            .iter()
            .any(|w| w.contains("decodificados")),
        "{:?}",
        inspection.warnings
    );
}

// ---------------------------------------------------------------- JPEG
//
// Files written by Pillow, not by Prumo: a 160 × 80 px white sheet with a
// horizontal band (rows 16-23, columns 16-143) and a vertical band (columns
// 32-39, rows 8-71).
const JPEG_GRAY: &[u8] = include_bytes!("fixtures/jpeg/cinza.jpg");
const JPEG_COLOR: &[u8] = include_bytes!("fixtures/jpeg/cor-progressivo-420.jpg");
const JPEG_CMYK: &[u8] = include_bytes!("fixtures/jpeg/cmyk.jpg");
const JPEG_TURNED: &[u8] = include_bytes!("fixtures/jpeg/foto-exif-6.jpg");
/// Chroma subsampling and quantisation move an edge by at most one pixel.
const JPEG_EDGE_PX: f64 = 1.0;

/// (direction, start, end, thickness) of each proposed band.
fn bands(project: &Project, id: Uuid) -> Vec<(TraceDirection, [f64; 2], [f64; 2], u32)> {
    vectorize(project, id, VectorizeOptions::default())
        .unwrap()
        .proposals
        .iter()
        .map(|p| (p.direction, p.a, p.b, p.thickness_px))
        .collect()
}

#[test]
fn jpeg_photos_are_read_in_the_displayed_position_with_known_bands() {
    for (name, bytes) in [
        ("cinza", JPEG_GRAY),
        ("cor", JPEG_COLOR),
        ("girada", JPEG_TURNED),
    ] {
        let mut project = empty();
        let id = import_ref(&mut project, import(name, bytes));
        let inspection = inspect(&project, id).unwrap();
        assert!(
            matches!(
                inspection.native,
                NativeUnits::Pixel {
                    width: 160,
                    height: 80
                }
            ),
            "{name}"
        );
        assert_eq!(inspection.scale, ScaleBasis::Unknown {}, "{name}");
        assert_eq!(
            inspection.warnings.iter().any(|w| w.contains("EXIF")),
            name == "girada"
        );
        // The expected positions are those of the PNG with the same drawing.
        let mut gray = vec![255u8; 160 * 80];
        for y in 0..80 {
            for x in 0..160 {
                if ((16..24).contains(&y) && (16..144).contains(&x))
                    || ((32..40).contains(&x) && (8..72).contains(&y))
                {
                    gray[y * 160 + x] = 0;
                }
            }
        }
        let mut exact = empty();
        let png = import_ref(&mut exact, import("exata", &png_bytes(160, 80, &gray)));
        let (found, expected) = (bands(&project, id), bands(&exact, png));
        assert_eq!(expected.len(), 2);
        assert_eq!(found.len(), 2, "{name}: {found:?}");
        for (f, e) in found.iter().zip(&expected) {
            assert_eq!(f.0, e.0, "{name}");
            for k in 0..2 {
                near(f.1[k], e.1[k], JPEG_EDGE_PX);
                near(f.2[k], e.2[k], JPEG_EDGE_PX);
            }
            assert!(f.3.abs_diff(e.3) <= 2, "{name}: {f:?} {e:?}");
        }
        assert!(project.objects.is_empty(), "foto não cria peças");
    }
}

#[test]
fn broken_or_unsupported_jpeg_is_refused_without_changes() {
    for (bytes, reason) in [
        (JPEG_CMYK.to_vec(), "espaço de cor"),
        (JPEG_GRAY[..JPEG_GRAY.len() / 2].to_vec(), "malformado"),
        (b"\xff\xd8\xff\xe0lixo".to_vec(), "malformado"),
        (enlarged(JPEG_GRAY), "limite"),
    ] {
        let mut project = empty();
        let before = project.clone();
        let error = try_ref(
            &mut project,
            ReferenceEdit::Import {
                id: Uuid::new_v4(),
                reference: Box::new(import("ruim", &bytes)),
            },
        )
        .unwrap_err();
        assert!(error.contains(reason), "{reason}: {error}");
        assert_eq!(project, before);
    }
}

/// Same file with 65 500 × 65 500 px declared in the frame header.
fn enlarged(jpeg: &[u8]) -> Vec<u8> {
    let mut out = jpeg.to_vec();
    let frame = out.windows(2).position(|w| w == [0xff, 0xc0]).unwrap();
    for at in [frame + 5, frame + 7] {
        out[at..at + 2].copy_from_slice(&65_500u16.to_be_bytes());
    }
    out
}

/// PDF page with one image of 160 × 80 px drawn on 320 × 160 pt.
fn pdf_image(entries: &str, data: &[u8]) -> Vec<u8> {
    pdf_with(
        &[
            (b"q 320 0 0 160 0 0 cm /Im1 Do Q".to_vec(), None, false),
            (
                format!("<< /Type /XObject /Subtype /Image /Width 160 /Height 80 {entries} /Length {} >>", data.len())
                    .into_bytes(),
                Some(data.to_vec()),
                false,
            ),
        ],
        b"/XObject << /Im1 5 0 R >>",
        b"",
        b"",
    )
}

#[test]
fn scanned_pdf_with_jpeg_is_vectorised_on_the_page() {
    let color = "/ColorSpace /DeviceGray /BitsPerComponent 8";
    let plain = pdf_image(&format!("{color} /Filter /DCTDecode"), JPEG_GRAY);
    let wrapped = pdf_image(
        &format!("{color} /Filter [/FlateDecode /DCTDecode]"),
        &zlib(JPEG_GRAY),
    );
    for bytes in [plain, wrapped] {
        let mut project = empty();
        let id = import_ref(&mut project, import("escaneado", &bytes));
        let found = bands(&project, id);
        assert_eq!(found.len(), 2);
        let (_, a, b, _) = found
            .iter()
            .find(|f| f.0 == TraceDirection::Horizontal)
            .unwrap();
        // By hand, 2 pt per pixel: columns 16 to 144, centre row 20 of 80.
        near(a[0], 32.0, 2.0 * JPEG_EDGE_PX);
        near(b[0], 288.0, 2.0 * JPEG_EDGE_PX);
        near(a[1], 160.0 - 40.0, 2.0 * JPEG_EDGE_PX);
    }
    // Undecodable image: kept as a reference, with the reason.
    let bytes = pdf_image(
        "/ColorSpace /DeviceCMYK /BitsPerComponent 8 /Filter /DCTDecode",
        JPEG_CMYK,
    );
    let mut project = empty();
    let id = import_ref(&mut project, import("cmyk", &bytes));
    let inspection = inspect(&project, id).unwrap();
    assert_eq!(inspection.counts.get("image"), Some(&1));
    assert!(
        inspection
            .warnings
            .iter()
            .any(|w| w.contains("espaço de cor"))
    );
}

/// Scanners store black and white pages inverted, with `/Decode [1 0]`.
#[test]
fn inverted_decode_array_of_a_scan_is_applied() {
    let ink = |x: usize, y: usize| (16..24).contains(&y) && (16..144).contains(&x);
    let pack = |ink_bit: bool| {
        let mut data = vec![0u8; 20 * 80];
        for y in 0..80 {
            for x in 0..160 {
                if ink(x, y) == ink_bit {
                    data[y * 20 + x / 8] |= 0x80 >> (x % 8);
                }
            }
        }
        zlib(&data)
    };
    let entries = "/ColorSpace /DeviceGray /BitsPerComponent 1 /Filter /FlateDecode";
    let mut results = Vec::new();
    // Usual: 0 is black. Inverted: 1 is black.
    for (extra, data) in [("", pack(false)), (" /Decode [1 0]", pack(true))] {
        let mut project = empty();
        let bytes = pdf_image(&format!("{entries}{extra}"), &data);
        let id = import_ref(&mut project, import("pb", &bytes));
        results.push(bands(&project, id));
    }
    assert_eq!(results[0].len(), 1);
    assert_eq!(results[0], results[1]);
}

/// A landscape sheet stored in portrait is read the way viewers show it.
#[test]
fn rotated_and_scaled_pages_are_read_in_displayed_coordinates() {
    // Sheet [0 0 842 595]; segment from (100, 50) to (300, 50).
    // Clockwise quarter turn: (x, y) → (y, 842 − x); half: (842 − x, 595 − y);
    // three quarters: (595 − y, x).
    for (attributes, a, b) in [
        ("", [100.0, 50.0], [300.0, 50.0]),
        ("/Rotate 90", [50.0, 742.0], [50.0, 542.0]),
        ("/Rotate 180", [742.0, 545.0], [542.0, 545.0]),
        ("/Rotate 270", [545.0, 100.0], [545.0, 300.0]),
        ("/Rotate -90", [545.0, 100.0], [545.0, 300.0]),
        ("/UserUnit 2", [200.0, 100.0], [600.0, 100.0]),
        ("/Rotate 90 /UserUnit 2", [100.0, 1484.0], [100.0, 1084.0]),
    ] {
        let mut project = empty();
        let id = import_ref(&mut project, import("prancha", &turned_page(attributes)));
        let points = inspect(&project, id).unwrap().entities[0]
            .primitive
            .key_points();
        for (point, expected) in points.iter().zip([a, b]) {
            near(point[0], expected[0], EPS);
            near(point[1], expected[1], EPS);
        }
    }
    let mut project = empty();
    let error = try_ref(
        &mut project,
        ReferenceEdit::Import {
            id: Uuid::new_v4(),
            reference: Box::new(import("torta", &turned_page("/Rotate 45"))),
        },
    )
    .unwrap_err();
    assert!(error.contains("/Rotate"), "{error}");
}

fn turned_page(attributes: &str) -> Vec<u8> {
    // Closes the resource dictionary of the fixture page and adds attributes.
    let page = format!(">> {attributes} /PieceInfo <<");
    let content = (b"100 50 m 300 50 l S".to_vec(), None, false);
    pdf_with(&[content], page.as_bytes(), b"", b"")
}
