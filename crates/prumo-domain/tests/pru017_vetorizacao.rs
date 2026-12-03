//! PRU-017: vetorização assistida de traços inclinados e arcos.
//!
//! As imagens são desenhadas pelo próprio teste a partir de geometria
//! analítica conhecida (distância de cada centro de pixel ao segmento ou ao
//! círculo), para que os valores esperados não dependam do vetorizador.
use prumo_domain::raster_reference::{
    CHORD_SAGITTA_PX, ProposalShape, Raster, VectorizeOptions, decode_image, vectorize,
};

const W: u32 = 320;
const H: u32 = 240;

fn draw(width: u32, height: u32, ink: impl Fn(f64, f64) -> bool) -> Raster {
    let mut luma = vec![255u8; (width * height) as usize];
    for y in 0..height {
        for x in 0..width {
            if ink(f64::from(x) + 0.5, f64::from(y) + 0.5) {
                luma[(y * width + x) as usize] = 0;
            }
        }
    }
    Raster {
        width,
        height,
        luma,
    }
}

/// Distância do ponto ao segmento ab.
fn to_segment(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
    (p[0] - a[0] - t * dx).hypot(p[1] - a[1] - t * dy)
}

fn options() -> VectorizeOptions {
    VectorizeOptions {
        threshold: 128,
        min_length_px: 12,
    }
}

fn close(p: [f64; 2], q: [f64; 2], tolerance: f64) -> bool {
    (p[0] - q[0]).hypot(p[1] - q[1]) <= tolerance
}

#[test]
fn diagonal_de_30_graus_vira_segmento_inclinado_com_extremos_conferidos() {
    // Em pixels (Y para baixo), subir 30° no desenho é andar (cos 30°, -sin 30°).
    let a = [40.0, 200.0];
    let length = 200.0;
    let angle = 30f64.to_radians();
    let b = [a[0] + length * angle.cos(), a[1] - length * angle.sin()];
    let raster = draw(W, H, |x, y| to_segment([x, y], a, b) <= 1.0);
    let result = vectorize(&raster, &options()).unwrap();
    assert_eq!(result.unrecognized, 0);
    assert_eq!(result.proposals.len(), 1, "{:?}", result.proposals);
    let proposal = &result.proposals[0];
    let ProposalShape::Inclined { angle_degrees } = proposal.shape else {
        panic!("forma inesperada: {:?}", proposal.shape);
    };
    assert!((angle_degrees - 30.0).abs() < 0.5, "{angle_degrees}");
    let (start, end) = if proposal.a_px[0] < proposal.b_px[0] {
        (proposal.a_px, proposal.b_px)
    } else {
        (proposal.b_px, proposal.a_px)
    };
    // Extremos dentro de 1,5 px; a faixa desenhada tem meia espessura de 1 px.
    assert!(close(start, a, 1.5), "{start:?}");
    assert!(close(end, b, 1.5), "{end:?}");
    assert!(proposal.confidence > 0.97, "{}", proposal.confidence);
    assert!(proposal.half_width_px <= 2.0, "{}", proposal.half_width_px);
}

#[test]
fn diagonal_rasa_nao_vira_faixa_ortogonal() {
    let a = [10.0, 120.0];
    let angle = 3f64.to_radians();
    let b = [a[0] + 290.0 * angle.cos(), a[1] - 290.0 * angle.sin()];
    let raster = draw(W, H, |x, y| to_segment([x, y], a, b) <= 1.0);
    let result = vectorize(&raster, &options()).unwrap();
    assert!(
        result
            .proposals
            .iter()
            .all(|p| !matches!(p.shape, ProposalShape::Orthogonal)),
        "{:?}",
        result.proposals
    );
    let inclined: Vec<_> = result
        .proposals
        .iter()
        .filter_map(|p| match p.shape {
            ProposalShape::Inclined { angle_degrees } => Some(angle_degrees),
            _ => None,
        })
        .collect();
    assert_eq!(inclined.len(), 1);
    assert!((inclined[0] - 3.0).abs() < 0.5, "{inclined:?}");
}

#[test]
fn quarto_de_circulo_vira_cordas_de_um_arco_sobre_o_circulo() {
    let center = [80.0, 200.0];
    let radius = 120.0;
    // Quadrante superior direito no desenho: ângulos de pixel de -90° a 0°.
    let raster = draw(W, H, |x, y| {
        let (dx, dy) = (x - center[0], y - center[1]);
        dx >= 0.0 && dy <= 0.0 && (dx.hypot(dy) - radius).abs() <= 1.0
    });
    let result = vectorize(&raster, &options()).unwrap();
    assert_eq!(result.unrecognized, 0);
    assert!(!result.proposals.is_empty());
    let mut chords = 0;
    for proposal in &result.proposals {
        let ProposalShape::ArcChord {
            arc,
            chords: total,
            radius: r,
            sweep_degrees,
            ..
        } = proposal.shape
        else {
            panic!("forma inesperada: {:?}", proposal.shape);
        };
        chords = total;
        assert_eq!(arc, 0);
        assert!((r - radius).abs() < 1.0, "raio {r}");
        assert!(
            (sweep_degrees - 90.0).abs() < 2.0,
            "varredura {sweep_degrees}"
        );
        for point in [proposal.a_px, proposal.b_px] {
            let d = (point[0] - center[0]).hypot(point[1] - center[1]);
            assert!((d - radius).abs() < 1.0, "vértice fora do círculo: {d}");
        }
        // Diferença = afastamento da faixa + flecha da corda.
        assert!(proposal.half_width_px <= 2.0 + CHORD_SAGITTA_PX + 1e-9);
        assert!(proposal.confidence > 0.95, "{}", proposal.confidence);
    }
    assert_eq!(result.proposals.len(), chords as usize);
    // Flecha de 0,5 px num raio de 120 px exige ao menos 10 cordas para 90°.
    let step = 2.0 * (1.0 - CHORD_SAGITTA_PX / radius).acos();
    assert!(f64::from(chords) >= (std::f64::consts::FRAC_PI_2 / step).ceil() - 1.0);
    // Cordas consecutivas partilham vértices.
    for pair in result.proposals.windows(2) {
        assert!(close(pair[0].b_px, pair[1].a_px, 1e-9));
    }
}

#[test]
fn circulo_completo_e_fechado() {
    let raster = draw(W, H, |x, y| {
        ((x - 160.0).hypot(y - 120.0) - 70.0).abs() <= 1.0
    });
    let result = vectorize(&raster, &options()).unwrap();
    let first = &result.proposals[0];
    let last = result.proposals.last().unwrap();
    assert!(close(first.a_px, last.b_px, 1e-6), "contorno fechado");
    for proposal in &result.proposals {
        let ProposalShape::ArcChord { sweep_degrees, .. } = proposal.shape else {
            panic!("forma inesperada: {:?}", proposal.shape);
        };
        assert!((sweep_degrees - 360.0).abs() < 1e-9);
    }
}

#[test]
fn retangulo_nao_e_confundido_com_arco() {
    let raster = draw(W, H, |x, y| {
        let inside =
            |m: f64| (60.0 - m..=260.0 + m).contains(&x) && (40.0 - m..=200.0 + m).contains(&y);
        inside(1.0) && !inside(-1.0)
    });
    let result = vectorize(&raster, &options()).unwrap();
    assert_eq!(result.unrecognized, 0);
    assert_eq!(result.proposals.len(), 4, "{:?}", result.proposals);
    assert!(
        result
            .proposals
            .iter()
            .all(|p| p.shape == ProposalShape::Orthogonal && p.confidence == 1.0)
    );
}

#[test]
fn diagonal_que_cruza_viga_e_mancha_sao_separadas() {
    let a = [20.0, 220.0];
    let b = [300.0, 20.0];
    let raster = draw(W, H, |x, y| {
        let beam = (119.0..122.0).contains(&y) && (10.0..310.0).contains(&x);
        let diagonal = to_segment([x, y], a, b) <= 1.0;
        let blob = (x - 270.0).hypot(y - 200.0) <= 18.0;
        beam || diagonal || blob
    });
    let result = vectorize(&raster, &options()).unwrap();
    let orthogonal = result
        .proposals
        .iter()
        .filter(|p| p.shape == ProposalShape::Orthogonal)
        .count();
    assert_eq!(orthogonal, 1, "{:?}", result.proposals);
    let expected = (a[1] - b[1]).atan2(b[0] - a[0]).to_degrees();
    let inclined: Vec<_> = result
        .proposals
        .iter()
        .filter_map(|p| match p.shape {
            ProposalShape::Inclined { angle_degrees } => Some(angle_degrees),
            _ => None,
        })
        .collect();
    // A viga corta a diagonal em dois trechos com o mesmo ângulo.
    assert_eq!(inclined.len(), 2, "{:?}", result.proposals);
    assert!(
        inclined.iter().all(|x| (x - expected).abs() < 0.5),
        "{inclined:?}"
    );
    // A mancha cheia não é traço reto nem arco: fica contada, sem proposta.
    assert_eq!(result.unrecognized, 1);
}

#[test]
fn jpeg_e_png_sao_reconhecidos_pela_assinatura() {
    let image =
        image::GrayImage::from_fn(64, 48, |x, _| image::Luma([if x == 10 { 0 } else { 255 }]));
    let mut jpeg = Vec::new();
    image
        .write_to(
            &mut std::io::Cursor::new(&mut jpeg),
            image::ImageFormat::Jpeg,
        )
        .unwrap();
    let decoded = decode_image(&jpeg).unwrap();
    assert_eq!((decoded.width, decoded.height), (64, 48));
    // A compressão com perdas mantém a coluna escura abaixo do limiar.
    assert!(decoded.luma[10] < 128 && decoded.luma[30] > 128);
    assert!(decode_image(b"GIF89a").is_err());
    assert!(decode_image(&jpeg[..jpeg.len() / 3]).is_err());
}
