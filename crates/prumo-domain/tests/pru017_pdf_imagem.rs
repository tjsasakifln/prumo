//! PRU-017: PDF vetorial, PDF raster e imagem com deformação.
//!
//! Os arquivos são gerados pelo próprio teste com geometria conhecida, para que
//! os valores esperados não dependam do leitor.
use flate2::{Compression, write::ZlibEncoder};
use prumo_domain::catalogue::{CatalogEntry, CatalogPayload, CatalogSource, SectionShape};
use prumo_domain::model::{
    MaterialFamily, MaterialInput, ModelEdit, SourceOrigin, apply_model_edit,
};
use prumo_domain::pdf_reference::{PdfError, PdfKind, read_pdf, read_pdf_page};
use prumo_domain::precalculation::{
    self, Calibration, DrawingMemberShape, PrecalculationEdit, ReferenceFormat,
};
use prumo_domain::raster_reference::{ControlPoint, VectorizeOptions, fit_affine};
use prumo_domain::surfaces;
use prumo_domain::units::{DensityInput, DensityUnit, PressureInput, PressureUnit};
use prumo_domain::{ChangeRecord, DomainError, LengthUnit, PROJECT_SCHEMA_VERSION, Project};
use std::io::Write;
use uuid::Uuid;

const TOL: f64 = 1e-9;

fn zlib(data: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

/// Monta um PDF com objetos numerados a partir de 1 e tabela xref correta.
fn pdf(objects: &[Vec<u8>]) -> Vec<u8> {
    let numbered: Vec<(u32, Vec<u8>)> = objects
        .iter()
        .enumerate()
        .map(|(i, o)| (i as u32 + 1, o.clone()))
        .collect();
    pdf_numbered(&numbered)
}

fn pdf_numbered(objects: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".to_vec();
    let mut offsets = Vec::new();
    for (number, body) in objects {
        offsets.push((*number, out.len()));
        out.extend(format!("{number} 0 obj\n").as_bytes());
        out.extend(body);
        out.extend(b"\nendobj\n");
    }
    let size = objects.iter().map(|(n, _)| *n).max().unwrap_or(0) + 1;
    let xref = out.len();
    out.extend(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for number in 1..size {
        match offsets.iter().find(|(n, _)| *n == number) {
            Some((_, offset)) => out.extend(format!("{offset:010} 00000 n \n").as_bytes()),
            None => out.extend(b"0000000000 00000 f \n"),
        }
    }
    out.extend(
        format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
    );
    out
}

fn stream(dict: &str, data: &[u8]) -> Vec<u8> {
    let mut out = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
    out.extend(data);
    out.extend(b"\nendstream");
    out
}

const VECTOR_CONTENT: &[u8] = b"q 2 0 0 2 10 10 cm 0 0 m 100 0 l S Q
/OC /oc1 BDC 0.5 w 100 200 50 25 re S EMC
0 0 m 10 10 20 20 30 30 c S
BT /F1 12 Tf (Planta) Tj ET
300 300 20 20 re f\n";

fn vector_pdf(compressed: bool) -> Vec<u8> {
    let content = if compressed {
        stream("/Filter /FlateDecode", &zlib(VECTOR_CONTENT))
    } else {
        stream("", VECTOR_CONTENT)
    };
    pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 595 842] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Properties << /oc1 5 0 R >> >> >>".to_vec(),
        content,
        b"<< /Type /OCG /Name (Estrutura) >>".to_vec(),
    ])
}

/// Mesma página, mas catálogo, páginas e página dentro de um /ObjStm comprimido.
fn object_stream_pdf() -> Vec<u8> {
    let inner = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 595 842] >>",
        "<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /Properties << /oc1 5 0 R >> >> >>",
    ];
    let mut header = String::new();
    let mut body = String::new();
    for (index, object) in inner.iter().enumerate() {
        header.push_str(&format!("{} {} ", index + 1, body.len()));
        body.push_str(object);
        body.push('\n');
    }
    let data = format!("{header}{body}");
    let first = header.len();
    // Catálogo, páginas e página (1 a 3) existem apenas dentro do /ObjStm (6).
    pdf_numbered(&[
        (4, stream("", VECTOR_CONTENT)),
        (5, b"<< /Type /OCG /Name (Estrutura) >>".to_vec()),
        (
            6,
            stream(
                &format!("/Type /ObjStm /N 3 /First {first} /Filter /FlateDecode"),
                &zlib(data.as_bytes()),
            ),
        ),
    ])
}

fn segment(r: &prumo_domain::pdf_reference::PdfReading, a: [f64; 2], b: [f64; 2]) -> bool {
    r.segments.iter().any(|s| {
        let near =
            |p: [f64; 2], q: [f64; 2]| (p[0] - q[0]).abs() < TOL && (p[1] - q[1]).abs() < TOL;
        (near(s.a, a) && near(s.b, b)) || (near(s.a, b) && near(s.b, a))
    })
}

#[test]
fn pdf_vetorial_extrai_tracos_transformados_camadas_e_omissoes() {
    for bytes in [vector_pdf(false), vector_pdf(true), object_stream_pdf()] {
        let r = read_pdf(&bytes).unwrap();
        assert_eq!(r.kind, PdfKind::Vector);
        assert_eq!((r.page_width_pt, r.page_height_pt), (595.0, 842.0));
        // Linha 0..100 com escala 2 e translação 10: (10,10) a (210,10).
        assert!(segment(&r, [10.0, 10.0], [210.0, 10.0]));
        // Retângulo 50 x 25 na camada opcional "Estrutura".
        assert!(segment(&r, [100.0, 200.0], [150.0, 200.0]));
        assert!(segment(&r, [150.0, 200.0], [150.0, 225.0]));
        assert_eq!(
            r.segments.iter().filter(|s| s.layer == "Estrutura").count(),
            4
        );
        assert_eq!(r.segments.len(), 5, "curva e preenchimento não viram traço");
        assert_eq!(r.omissions["curva_bezier"], 1);
        assert_eq!(r.omissions["texto"], 1);
        assert_eq!(r.omissions["preenchimento_sem_traco"], 1);
    }
}

#[test]
fn pdf_truncado_criptografado_girado_ou_excessivo_e_recusado() {
    let good = vector_pdf(true);
    assert!(read_pdf(&good[..good.len() - 20]).is_err());
    assert!(read_pdf(b"not a pdf").is_err());
    let encrypted = String::from_utf8_lossy(&good)
        .replace(
            "/Size 6 /Root 1 0 R",
            "/Size 6 /Root 1 0 R /Encrypt << /Filter /Standard >>",
        )
        .into_bytes();
    assert!(matches!(
        read_pdf(&encrypted),
        Err(PdfError::Unsupported(_))
    ));
    // Giro que não é múltiplo de 90 graus não tem orientação de exibição definida.
    let skewed = String::from_utf8_lossy(&vector_pdf(false))
        .replace("/Count 1 /MediaBox", "/Count 1 /Rotate 45 /MediaBox")
        .into_bytes();
    assert!(matches!(read_pdf(&skewed), Err(PdfError::Invalid(_))));
    // Bomba de descompressão: 80 MiB de zeros comprimidos.
    let bomb = zlib(&vec![b' '; 80 * 1024 * 1024]);
    let bomb_pdf = pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 595 842] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>".to_vec(),
        stream("/Filter /FlateDecode", &bomb),
    ]);
    assert!(matches!(
        read_pdf(&bomb_pdf),
        Err(PdfError::ResourceLimit(_))
    ));
    let unbalanced = pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 595 842] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>".to_vec(),
        stream("", b"Q 0 0 m 1 1 l S"),
    ]);
    assert!(read_pdf(&unbalanced).is_err());
}

/// Imagem 40 x 30 em tons de cinza: linha escura na linha 10 (x 5..35) e coluna 20 (y 2..28).
fn gray_image() -> Vec<u8> {
    let mut pixels = vec![255u8; 40 * 30];
    for x in 5..35 {
        pixels[10 * 40 + x] = 0;
    }
    for y in 2..28 {
        pixels[y * 40 + 20] = 0;
    }
    pixels
}

fn raster_pdf() -> Vec<u8> {
    pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 595 842] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /XObject << /Im1 5 0 R >> >> >>".to_vec(),
        stream("", b"q 400 0 0 300 0 0 cm /Im1 Do Q"),
        stream(
            "/Type /XObject /Subtype /Image /Width 40 /Height 30 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /FlateDecode",
            &zlib(&gray_image()),
        ),
    ])
}

fn png(width: u32, height: u32, draw: impl Fn(u32, u32) -> bool) -> Vec<u8> {
    let image = image::GrayImage::from_fn(width, height, |x, y| {
        image::Luma([if draw(x, y) { 0 } else { 255 }])
    });
    let mut bytes = Vec::new();
    image
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
    bytes
}

fn base64(bytes: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(A[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn project() -> (Project, Uuid, Uuid) {
    let mut p = Project {
        schema_version: PROJECT_SCHEMA_VERSION,
        id: Uuid::new_v4(),
        name: "Referências PDF e imagem".into(),
        revision: 1,
        units: LengthUnit::Metre,
        objects: vec![],
        environments: vec![],
        networks: vec![],
        ports: vec![],
        connections: vec![],
        history: vec![ChangeRecord {
            revision: 1,
            actor: "revisor".into(),
            operation: "create".into(),
            timestamp_unix_ms: 0,
        }],
        normative: Default::default(),
        model: Default::default(),
        dependencies: Default::default(),
        extensions: Default::default(),
    };
    edit(
        &mut p,
        ModelEdit::AddMaterial {
            material: MaterialInput {
                name: "Concreto".into(),
                family: MaterialFamily::Concrete,
                elastic_modulus: PressureInput {
                    value: 25.,
                    unit: PressureUnit::Gigapascal,
                },
                density: DensityInput {
                    value: 2500.,
                    unit: DensityUnit::KilogramPerCubicMetre,
                },
                poisson_ratio: 0.2,
            },
        },
    )
    .unwrap();
    let section = Uuid::new_v4();
    edit(
        &mut p,
        ModelEdit::PutCatalogEntry {
            entry: CatalogEntry {
                id: section,
                revision: 1,
                name: "20 x 40".into(),
                source: CatalogSource {
                    publisher: "Prumo test".into(),
                    reference: "Dimensões independentes".into(),
                    edition: "1".into(),
                    revision: "1".into(),
                    data_license: "Original fixture".into(),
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
    let material = p.model.materials[0].id;
    (p, material, section)
}

fn edit(p: &mut Project, edit: ModelEdit) -> Result<(), DomainError> {
    let mut candidate = p.clone();
    apply_model_edit(&mut candidate, edit, "revisor")?;
    candidate.revision += 1;
    candidate.history.push(ChangeRecord {
        revision: candidate.revision,
        actor: "revisor".into(),
        operation: "model.edit".into(),
        timestamp_unix_ms: candidate.revision,
    });
    candidate.validate()?;
    *p = candidate;
    Ok(())
}

fn stage(p: &mut Project, command: PrecalculationEdit) -> Result<(), DomainError> {
    edit(p, ModelEdit::EditPrecalculation { command })
}

/// 50 pt do desenho correspondem a 5 m: 0,1 m por ponto nas duas cotas.
fn calibration() -> Calibration {
    Calibration {
        measured_a: 50.0,
        actual_a_m: 5.0,
        measured_b: 25.0,
        actual_b_m: 2.5,
    }
}

fn import(
    p: &mut Project,
    id: Uuid,
    format: ReferenceFormat,
    bytes: &[u8],
    control_points: Vec<ControlPoint>,
    vectorize: Option<VectorizeOptions>,
) -> Result<(), DomainError> {
    stage(
        p,
        PrecalculationEdit::ImportDrawingFile {
            id,
            label: "Planta de arquitetura".into(),
            format,
            source_base64: base64(bytes),
            expected_sha256: None,
            calibration: calibration(),
            origin_m: [100.0, 200.0, 3.0],
            residual_limit_m: (!control_points.is_empty()).then_some(0.01),
            control_points,
            vectorize,
            page: None,
        },
    )
}

#[test]
fn contorno_de_pdf_vetorial_vira_laje_editavel_com_distancia_conferida() {
    let (mut p, material, _) = project();
    let id = Uuid::new_v4();
    import(
        &mut p,
        id,
        ReferenceFormat::PdfVector,
        &vector_pdf(true),
        vec![],
        None,
    )
    .unwrap();
    let state = precalculation::state(&p).unwrap();
    let drawing = &state.drawings[0];
    assert_eq!(drawing.format, ReferenceFormat::PdfVector);
    let record = &state.drawing_files[&id];
    assert_eq!(record.drawing_unit, "pt");
    assert_eq!(record.layers, vec!["Estrutura", "PDF"]);
    let rectangle: Vec<_> = drawing
        .traces
        .iter()
        .filter(|t| t.layer == "Estrutura")
        .map(|t| t.id)
        .collect();
    // Antes: largura de 50 pt no desenho. Nenhuma peça foi criada pela importação.
    assert!(p.objects.is_empty());
    let snapshot = p.clone();
    // Sequência aberta é recusada.
    assert!(
        stage(
            &mut p,
            PrecalculationEdit::PromoteDrawingContour {
                reference_id: id,
                trace_ids: rectangle[..3].to_vec(),
                name: "Laje".into(),
                material_id: material,
                thickness_m: 0.12,
                confirm_dimensions: true,
            },
        )
        .is_err()
    );
    assert_eq!(p, snapshot);
    stage(
        &mut p,
        PrecalculationEdit::PromoteDrawingContour {
            reference_id: id,
            trace_ids: rectangle.clone(),
            name: "Laje L1".into(),
            material_id: material,
            thickness_m: 0.12,
            confirm_dimensions: true,
        },
    )
    .unwrap();
    // Depois: 50 pt x 0,1 m/pt = 5 m; 25 pt = 2,5 m; origem 100 + 100 pt x 0,1.
    let slab = p.objects.last().unwrap();
    let spec = surfaces::metadata(slab).unwrap().unwrap().surface;
    let origin = spec.frame.origin_m.as_array();
    assert!((origin[0] - 110.0).abs() < TOL && (origin[1] - 220.0).abs() < TOL);
    assert!((origin[2] - 3.0).abs() < TOL);
    let xs: Vec<f64> = spec.outline.iter().map(|p| p.x_m).collect();
    let ys: Vec<f64> = spec.outline.iter().map(|p| p.y_m).collect();
    let width =
        xs.iter().cloned().fold(f64::MIN, f64::max) - xs.iter().cloned().fold(f64::MAX, f64::min);
    let depth =
        ys.iter().cloned().fold(f64::MIN, f64::max) - ys.iter().cloned().fold(f64::MAX, f64::min);
    assert!((width - 5.0).abs() < TOL, "{width}");
    assert!((depth - 2.5).abs() < TOL, "{depth}");
    match &p.model.identities[&slab.id].origin {
        SourceOrigin::Imported {
            system, reference, ..
        } => {
            assert_eq!(system, "PdfVector");
            assert_eq!(reference, &drawing.sha256);
        }
        other => panic!("origem inesperada {other:?}"),
    }
    let state = precalculation::state(&p).unwrap();
    assert_eq!(state.contours[0].trace_ids, rectangle);
    assert_eq!(state.contours[0].object_id, slab.id);
}

#[test]
fn pdf_raster_e_vetorizado_como_proposta_e_exige_conferencia_antes_da_promocao() {
    let (mut p, material, section) = project();
    let id = Uuid::new_v4();
    let bytes = raster_pdf();
    // O tipo declarado precisa corresponder ao conteúdo.
    assert!(import(&mut p, id, ReferenceFormat::PdfVector, &bytes, vec![], None).is_err());
    let options = VectorizeOptions {
        threshold: 128,
        min_length_px: 10,
    };
    import(
        &mut p,
        id,
        ReferenceFormat::PdfRaster,
        &bytes,
        vec![],
        Some(options.clone()),
    )
    .unwrap();
    let state = precalculation::state(&p).unwrap();
    let record = &state.drawing_files[&id];
    assert_eq!(record.raster_size_px, Some([40, 30]));
    let drawing = &state.drawings[0];
    // Pixel x 5..35 -> página 50..350 pt; linha 10 (centro 10,5) -> y = (1 - 10,5/30) x 300.
    let horizontal = drawing
        .traces
        .iter()
        .find(|t| (t.a[1] - t.b[1]).abs() < TOL)
        .unwrap();
    assert!((horizontal.a[0] - 50.0).abs() < TOL && (horizontal.b[0] - 350.0).abs() < TOL);
    assert!((horizontal.a[1] - 195.0).abs() < TOL);
    let proposal = &record.proposals[&horizontal.id];
    assert_eq!(proposal.confidence, 1.0);
    // Meia espessura de um pixel = 0,5 px x 10 pt/px.
    assert!((proposal.difference - 5.0).abs() < TOL);

    let promote = |p: &mut Project| {
        stage(
            p,
            PrecalculationEdit::PromoteDrawingMember {
                reference_id: id,
                trace_id: horizontal.id,
                member_id: Uuid::new_v4(),
                name: "V1".into(),
                shape: DrawingMemberShape::Beam {},
                material_id: material,
                section_id: section,
                confirm_dimensions: true,
            },
        )
    };
    let error = promote(&mut p).unwrap_err().to_string();
    assert!(error.contains("pontos de controle"), "{error}");
    // Com três pontos de controle coerentes com a calibração (0,1 m/pt), a promoção é aceita.
    let points = vec![
        ControlPoint {
            drawing: [0.0, 0.0],
            known_m: [0.0, 0.0],
        },
        ControlPoint {
            drawing: [400.0, 0.0],
            known_m: [40.0, 0.0],
        },
        ControlPoint {
            drawing: [0.0, 300.0],
            known_m: [0.0, 30.0],
        },
    ];
    let mut reimport = p.clone();
    stage(
        &mut reimport,
        PrecalculationEdit::ImportDrawingFile {
            id,
            label: "Planta escaneada".into(),
            format: ReferenceFormat::PdfRaster,
            source_base64: base64(&bytes),
            expected_sha256: Some(drawing.sha256.clone()),
            calibration: calibration(),
            origin_m: [100.0, 200.0, 3.0],
            control_points: points,
            residual_limit_m: Some(0.01),
            vectorize: Some(options),
            page: None,
        },
    )
    .unwrap();
    promote(&mut reimport).unwrap();
    let beam = reimport.objects.last().unwrap();
    // Viga de 300 pt x 0,1 m/pt = 30 m, a partir da origem da referência.
    assert!((beam.start_m.as_array()[0] - 105.0).abs() < TOL);
    assert!((beam.end_m.as_array()[0] - 135.0).abs() < TOL);
}

#[test]
fn imagem_esticada_cisalhada_ou_em_perspectiva_e_identificada() {
    // Retângulo de 100 x 50 px conhecido como 1 m x 0,5 m.
    let known = [[0.0, 0.0], [1.0, 0.0], [0.0, 0.5], [1.0, 0.5]];
    let fit = |measured: [[f64; 2]; 4]| {
        fit_affine(
            &measured
                .iter()
                .zip(known)
                .map(|(d, k)| ControlPoint {
                    drawing: *d,
                    known_m: k,
                })
                .collect::<Vec<_>>(),
            0.002,
        )
        .unwrap()
    };
    let straight = fit([[0.0, 0.0], [100.0, 0.0], [0.0, 50.0], [100.0, 50.0]]);
    assert!(!straight.deformed, "{:?}", straight.reasons);
    assert!((straight.scale_x - 0.01).abs() < 1e-12);
    assert!(straight.max_residual_m < 1e-12);
    // Esticada 5% em X: anisotropia 1 - 1/1,05.
    let stretched = fit([[0.0, 0.0], [105.0, 0.0], [0.0, 50.0], [105.0, 50.0]]);
    assert!(stretched.deformed);
    assert!((stretched.anisotropy - (1.0 - 1.0 / 1.05)).abs() < 1e-12);
    // Cisalhada: topo deslocado 10 px.
    let sheared = fit([[0.0, 0.0], [100.0, 0.0], [10.0, 50.0], [110.0, 50.0]]);
    assert!(sheared.deformed);
    assert!(sheared.shear_degrees > 5.0, "{}", sheared.shear_degrees);
    // Perspectiva: um canto deslocado; nenhum ajuste afim reproduz os quatro pontos.
    let perspective = fit([[0.0, 0.0], [100.0, 0.0], [0.0, 50.0], [92.0, 46.0]]);
    assert!(perspective.deformed);
    assert!(perspective.max_residual_m > 0.002);
    // Pontos colineares não determinam a transformação.
    assert!(
        fit_affine(
            &[[0.0, 0.0], [1.0, 1.0], [2.0, 2.0]]
                .iter()
                .map(|d| ControlPoint {
                    drawing: *d,
                    known_m: *d
                })
                .collect::<Vec<_>>(),
            0.01,
        )
        .is_err()
    );
}

#[test]
fn png_deformado_bloqueia_promocao_e_proposta_mantem_confianca_e_diferenca() {
    let (mut p, material, section) = project();
    // Traço de 3 px de espessura (linhas 20 a 22) de x = 10 a 190 em imagem 200 x 100.
    let bytes = png(200, 100, |x, y| {
        (20..23).contains(&y) && (10..190).contains(&x)
    });
    let id = Uuid::new_v4();
    let deformed = vec![
        ControlPoint {
            drawing: [0.0, 0.0],
            known_m: [0.0, 0.0],
        },
        ControlPoint {
            drawing: [105.0, 0.0],
            known_m: [1.0, 0.0],
        },
        ControlPoint {
            drawing: [0.0, 50.0],
            known_m: [0.0, 0.5],
        },
        ControlPoint {
            drawing: [105.0, 50.0],
            known_m: [1.0, 0.5],
        },
    ];
    import(
        &mut p,
        id,
        ReferenceFormat::Image,
        &bytes,
        deformed,
        Some(VectorizeOptions {
            threshold: 128,
            min_length_px: 20,
        }),
    )
    .unwrap();
    let state = precalculation::state(&p).unwrap();
    let record = &state.drawing_files[&id];
    assert!(record.fit.as_ref().unwrap().deformed);
    let trace = &state.drawings[0].traces[0];
    // Linha central 21,5 px a partir do topo -> y = 100 - 21,5 = 78,5 no desenho.
    assert!((trace.a[1] - 78.5).abs() < TOL && (trace.a[0] - 10.0).abs() < TOL);
    assert!((trace.b[0] - 190.0).abs() < TOL);
    assert_eq!(record.proposals[&trace.id].confidence, 1.0);
    assert!((record.proposals[&trace.id].difference - 1.5).abs() < TOL);
    let snapshot = p.clone();
    let error = stage(
        &mut p,
        PrecalculationEdit::PromoteDrawingMember {
            reference_id: id,
            trace_id: trace.id,
            member_id: Uuid::new_v4(),
            name: "V1".into(),
            shape: DrawingMemberShape::Beam {},
            material_id: material,
            section_id: section,
            confirm_dimensions: true,
        },
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("deformada"), "{error}");
    assert_eq!(p, snapshot);
    // Uma imagem que não é PNG é recusada.
    assert!(
        import(
            &mut p,
            Uuid::new_v4(),
            ReferenceFormat::Image,
            b"GIF89a",
            vec![],
            None
        )
        .is_err()
    );
}

/// Exibição de uma página girada no sentido horário, calculada de forma
/// independente do leitor: (u, v) relativos ao canto inferior esquerdo da caixa.
fn displayed(rotate: i32, p: [f64; 2], origin: [f64; 2], size: [f64; 2]) -> [f64; 2] {
    let (u, v) = (p[0] - origin[0], p[1] - origin[1]);
    let [w, h] = size;
    match rotate.rem_euclid(360) {
        0 => p,
        90 => [v, w - u],
        180 => [w - u, h - v],
        270 => [h - v, u],
        _ => unreachable!(),
    }
}

#[test]
fn pdf_girado_e_lido_na_orientacao_de_exibicao() {
    for (rotate, media, origin) in [
        (90_i32, "[0 0 595 842]", [0.0, 0.0]),
        (180, "[0 0 595 842]", [0.0, 0.0]),
        (270, "[0 0 595 842]", [0.0, 0.0]),
        (-90, "[0 0 595 842]", [0.0, 0.0]),
        (450, "[0 0 595 842]", [0.0, 0.0]),
        // Caixa com origem negativa: o conteúdo continua dentro da página.
        (90, "[-100 -50 495 792]", [-100.0, -50.0]),
    ] {
        let bytes = String::from_utf8_lossy(&vector_pdf(false))
            .replace(
                "/Count 1 /MediaBox [0 0 595 842]",
                &format!("/Count 1 /Rotate {rotate} /MediaBox {media}"),
            )
            .into_bytes();
        let r = read_pdf(&bytes).unwrap();
        let normal = rotate.rem_euclid(360);
        assert_eq!(i32::from(r.rotation_degrees), normal);
        let size = [595.0, 842.0];
        let expected_size = if normal % 180 == 0 {
            (595.0, 842.0)
        } else {
            (842.0, 595.0)
        };
        assert_eq!((r.page_width_pt, r.page_height_pt), expected_size);
        // Linha (10,10)-(210,10) e lado do retângulo (150,200)-(150,225) na página.
        for (a, b) in [
            ([10.0, 10.0], [210.0, 10.0]),
            ([150.0, 200.0], [150.0, 225.0]),
        ] {
            assert!(
                segment(
                    &r,
                    displayed(rotate, a, origin, size),
                    displayed(rotate, b, origin, size)
                ),
                "giro {rotate}: {:?}",
                r.segments
            );
        }
        // O giro não altera distâncias: a calibração por cotas continua válida.
        let line = r
            .segments
            .iter()
            .find(|s| ((s.b[0] - s.a[0]).hypot(s.b[1] - s.a[1]) - 200.0).abs() < TOL);
        assert!(line.is_some());
        // Toda a geometria fica dentro da página exibida.
        for s in &r.segments {
            for p in [s.a, s.b] {
                assert!(p[0] >= -TOL && p[0] <= r.page_width_pt + TOL);
                assert!(p[1] >= -TOL && p[1] <= r.page_height_pt + TOL);
            }
        }
    }
}

/// Três páginas: a primeira dentro de um nó intermediário que herda a MediaBox.
fn three_page_pdf() -> Vec<u8> {
    pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 5 0 R 7 0 R] /Count 3 >>".to_vec(),
        b"<< /Type /Pages /Parent 2 0 R /Kids [4 0 R] /Count 1 /MediaBox [0 0 420 297] >>".to_vec(),
        b"<< /Type /Page /Parent 3 0 R /Contents 9 0 R >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 841 594] /Contents 6 0 R >>".to_vec(),
        stream("", b"0 0 m 300 0 l S 0 0 m 0 150 l S"),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 8 0 R >>".to_vec(),
        stream("", b"0 0 m 1 1 l S"),
        stream("", b"0 0 m 10 0 l S"),
    ])
}

#[test]
fn pdf_de_varias_paginas_le_a_pagina_escolhida() {
    let bytes = three_page_pdf();
    let first = read_pdf(&bytes).unwrap();
    assert_eq!((first.page, first.page_count), (1, 3));
    assert_eq!((first.page_width_pt, first.page_height_pt), (420.0, 297.0));
    assert!(segment(&first, [0.0, 0.0], [10.0, 0.0]));
    let second = read_pdf_page(&bytes, 2).unwrap();
    assert_eq!((second.page, second.page_count), (2, 3));
    assert_eq!(
        (second.page_width_pt, second.page_height_pt),
        (841.0, 594.0)
    );
    assert_eq!(second.segments.len(), 2);
    assert!(segment(&second, [0.0, 0.0], [300.0, 0.0]));
    assert!(segment(&second, [0.0, 0.0], [0.0, 150.0]));
    let third = read_pdf_page(&bytes, 3).unwrap();
    assert!(segment(&third, [0.0, 0.0], [1.0, 1.0]));
    for missing in [0, 4, 10_001] {
        assert!(matches!(
            read_pdf_page(&bytes, missing),
            Err(PdfError::Invalid(_))
        ));
    }

    // A escolha de página chega ao registro da referência e o tamanho exibido acompanha.
    let (mut p, _, _) = project();
    let id = Uuid::new_v4();
    stage(
        &mut p,
        PrecalculationEdit::ImportDrawingFile {
            id,
            label: "Prancha 2".into(),
            format: ReferenceFormat::PdfVector,
            source_base64: base64(&bytes),
            expected_sha256: None,
            calibration: calibration(),
            origin_m: [0.0, 0.0, 0.0],
            control_points: vec![],
            residual_limit_m: None,
            vectorize: None,
            page: Some(2),
        },
    )
    .unwrap();
    let state = precalculation::state(&p).unwrap();
    let record = &state.drawing_files[&id];
    let page = record.pdf_page.unwrap();
    assert_eq!(
        (page.page, page.page_count, page.rotation_degrees),
        (2, 3, 0)
    );
    assert_eq!(record.page_size, Some([841.0, 594.0]));
    assert_eq!(state.drawings[0].traces.len(), 2);
    // Página inexistente e página em imagem são recusadas sem alterar o projeto.
    let snapshot = p.clone();
    let mut command = |format, page| {
        stage(
            &mut p,
            PrecalculationEdit::ImportDrawingFile {
                id: Uuid::new_v4(),
                label: "Recusada".into(),
                format,
                source_base64: base64(&bytes),
                expected_sha256: None,
                calibration: calibration(),
                origin_m: [0.0, 0.0, 0.0],
                control_points: vec![],
                residual_limit_m: None,
                vectorize: None,
                page,
            },
        )
        .unwrap_err()
        .to_string()
    };
    assert!(command(ReferenceFormat::PdfVector, Some(4)).contains("não existe"));
    assert!(command(ReferenceFormat::Image, Some(1)).contains("somente para PDF"));
    assert_eq!(p, snapshot);
}

fn jpeg(pixels: &[u8], width: u32, height: u32) -> Vec<u8> {
    let image = image::GrayImage::from_raw(width, height, pixels.to_vec()).unwrap();
    let mut bytes = Vec::new();
    image
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Jpeg,
        )
        .unwrap();
    bytes
}

#[test]
fn pdf_raster_com_jpeg_e_imagem_jpeg_sao_vetorizados() {
    let data = jpeg(&gray_image(), 40, 30);
    let bytes = pdf(&[
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 595 842] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R /Resources << /XObject << /Im1 5 0 R >> >> >>".to_vec(),
        stream("", b"q 400 0 0 300 0 0 cm /Im1 Do Q"),
        stream(
            "/Type /XObject /Subtype /Image /Width 40 /Height 30 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /DCTDecode",
            &data,
        ),
    ]);
    let reading = read_pdf(&bytes).unwrap();
    assert_eq!(reading.kind, PdfKind::Raster);
    let luma = reading.images[0].luma.as_ref().expect("JPEG decodificado");
    assert_eq!(luma.len(), 40 * 30);
    // Linha escura na linha 10 e fundo claro, apesar da compressão com perdas.
    assert!(luma[10 * 40 + 12] < 128 && luma[5 * 40 + 12] > 128);

    let options = VectorizeOptions {
        threshold: 128,
        min_length_px: 10,
    };
    let (mut p, _, _) = project();
    let id = Uuid::new_v4();
    import(
        &mut p,
        id,
        ReferenceFormat::PdfRaster,
        &bytes,
        vec![],
        Some(options.clone()),
    )
    .unwrap();
    let state = precalculation::state(&p).unwrap();
    // A linha da imagem (y = 195 pt na página) é proposta, dentro da diferença declarada.
    let horizontal = state.drawings[0]
        .traces
        .iter()
        .find(|t| (t.a[1] - t.b[1]).abs() < TOL && (t.b[0] - t.a[0]).abs() > 200.0)
        .expect("proposta horizontal");
    let difference = state.drawing_files[&id].proposals[&horizontal.id].difference;
    assert!((horizontal.a[1] - 195.0).abs() <= difference + TOL);

    // Arquivo JPEG importado como imagem.
    let image_id = Uuid::new_v4();
    let png_like = jpeg(&gray_image(), 40, 30);
    import(
        &mut p,
        image_id,
        ReferenceFormat::Image,
        &png_like,
        vec![],
        Some(options),
    )
    .unwrap();
    let state = precalculation::state(&p).unwrap();
    let record = &state.drawing_files[&image_id];
    assert_eq!(record.raster_size_px, Some([40, 30]));
    assert!(!record.proposals.is_empty());
}
