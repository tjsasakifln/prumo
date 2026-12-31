//! Comparação do núcleo de concreto com exemplos publicados por terceiros.
//!
//! Fontes, só com dados e resultados numéricos:
//! - [FS] Bastos, P. S., "Flexão normal simples: vigas", UNESP Bauru.
//! - [TV] Bastos, P. S., "Torção em vigas de concreto armado", UNESP Bauru, 2024.
//! - [AP] Pinheiro, Baraldi e Porem, "Ábacos para flexão oblíqua", EESC-USP.
//! - [MP] Pastore, M. F., dissertação sobre pilares esbeltos de seção
//!   retangular em flexão composta oblíqua, EESC-USP, 2020.
//!
//! As tolerâncias foram fixadas antes de rodar a comparação.
use prumo_mechanics::concrete::*;
use prumo_mechanics::concrete_beam::*;
use prumo_mechanics::concrete_column::{CurvatureMethod, between, refined};
use prumo_mechanics::declared::{Coefficient, NormReference, ValueOrigin};

/// As fontes de flexão usam o diagrama retangular de 0,8x; o Prumo integra a
/// parábola-retângulo.
const BENDING: f64 = 0.015;
/// ω lido em curvas de ábaco.
const ABACUS: f64 = 0.05;
const ULTIMATE: f64 = 0.01;
const GENERAL_METHOD: f64 = 0.03;
/// Valores publicados com três algarismos.
const TRUSS: f64 = 0.02;

fn reference() -> NormReference {
    NormReference {
        norm: "exemplo publicado".into(),
        edition: "ver fonte".into(),
        item: "dados do exemplo".into(),
        condition: "comparação".into(),
        informed_by: "teste".into(),
    }
}
fn c(value: f64) -> Coefficient {
    Coefficient {
        value,
        reference: reference(),
    }
}
fn origin() -> ValueOrigin {
    ValueOrigin {
        source: "exemplo publicado".into(),
        justification: "comparação".into(),
    }
}
fn concrete(fck: f64) -> ConcreteMaterial {
    ConcreteMaterial {
        name: format!("C{fck}"),
        fck_pa: fck * 1.0e6,
        fck_origin: origin(),
        minimum_fck_pa: c(20.0e6),
        maximum_fck_pa: c(50.0e6),
        mean_increment_pa: c(0.0),
        partial_factor: c(1.4),
        long_term_factor: c(0.85),
        age_factor: c(1.0),
        age_days: 28.0,
        peak_strain: c(0.002),
        ultimate_strain: c(0.0035),
        exponent: c(2.0),
        service_modulus_pa: c(25.0e9),
        tensile_strength_pa: c(0.0),
    }
}
fn steel() -> SteelMaterial {
    SteelMaterial {
        name: "CA-50".into(),
        fyk_pa: 500.0e6,
        fyk_origin: origin(),
        partial_factor: c(1.15),
        modulus_pa: c(210.0e9),
        ultimate_strain: c(0.01),
    }
}
/// `n` barras iguais com a área total em cm², em linha, em metros.
fn row(n: usize, area_cm2: f64, y: [f64; 2], z: f64) -> Vec<Bar> {
    let d = (4.0 * area_cm2 * 1.0e-4 / (n as f64 * std::f64::consts::PI)).sqrt();
    (0..n)
        .map(|i| Bar {
            y_m: y[0] + (y[1] - y[0]) * i as f64 / (n - 1) as f64,
            z_m: z,
            diameter_m: d,
        })
        .collect()
}
fn rectangle(b: f64, h: f64) -> Vec<[f64; 2]> {
    vec![[0.0, 0.0], [b, 0.0], [b, h], [0.0, h]]
}
/// Mesa em cima, origem no canto da alma.
fn tee(bf: f64, hf: f64, bw: f64, h: f64) -> Vec<[f64; 2]> {
    let o = (bf - bw) / 2.0;
    vec![
        [0.0, 0.0],
        [bw, 0.0],
        [bw, h - hf],
        [bw + o, h - hf],
        [bw + o, h],
        [-o, h],
        [-o, h - hf],
        [0.0, h - hf],
    ]
}
fn near(what: &str, value: f64, published: f64, tolerance: f64) {
    let e = value / published - 1.0;
    println!(
        "{what}: Prumo {value:.4}, publicado {published:.4}, diferença {:+.2} %",
        100.0 * e
    );
    assert!(e.abs() <= tolerance, "{what}: {value} contra {published}");
}

/// Momento resistente (kN·cm) com a face de baixo tracionada.
fn moment(fck: f64, outline: Vec<[f64; 2]>, bars: Vec<Bar>) -> f64 {
    let (m, s) = (concrete(fck), steel());
    let section = Section::new(
        SectionGeometry {
            outline_m: outline,
            openings_m: vec![],
            bars,
            deduct_bar_area: false,
        },
        &m,
        &s,
    )
    .unwrap();
    -section
        .capacity(Forces {
            n: 0.0,
            my: -1.0e3,
            mz: 0.0,
        })
        .unwrap()
        .resistance
        .my
        / 10.0
}

#[test]
fn simple_bending_of_bastos() {
    // (nome, fck, bw, h, d, As, Md) em m, cm² e kN·cm.
    for (name, fck, b, h, d, area, md) in [
        ("[FS] 7.3-1", 20.0, 0.20, 0.50, 0.47, 8.10, 14_000.0),
        ("[FS] 7.3-2a", 25.0, 0.20, 0.60, 0.555, 8.24, 17_598.0),
        ("[FS] 7.3-2b", 25.0, 0.20, 0.50, 0.44, 11.20, 17_598.0),
        ("[FS] 7.3-3", 25.0, 0.22, 0.60, 0.55, 9.95, 21_000.0),
        ("[FS] 7.3-4", 20.0, 0.20, 0.50, 0.46, 8.00, 1.4 * 9_650.0),
        ("[FS] 7.3-5", 25.0, 0.20, 0.40, 0.36, 9.45, 1.4 * 8_581.0),
    ] {
        near(
            name,
            moment(fck, rectangle(b, h), row(2, area, [0.05, b - 0.05], h - d)),
            md,
            BENDING,
        );
    }
}

#[test]
fn double_reinforcement_of_bastos() {
    for (name, fck, b, h, d, dc, area, top, md) in [
        (
            "[FS] dupla 1",
            25.0,
            0.20,
            0.50,
            0.45,
            0.03,
            13.41,
            2.10,
            21_980.0,
        ),
        (
            "[FS] dupla 2",
            30.0,
            0.14,
            0.60,
            0.54,
            0.04,
            13.17,
            2.03,
            25_900.0,
        ),
    ] {
        let mut bars = row(2, area, [0.04, b - 0.04], h - d);
        bars.extend(row(2, top, [0.04, b - 0.04], h - dc));
        near(name, moment(fck, rectangle(b, h), bars), md, BENDING);
    }
}

#[test]
fn t_sections_of_bastos() {
    for (name, fck, bf, hf, bw, h, d, area, md) in [
        (
            "[FS] T 1, linha neutra na mesa",
            20.0,
            1.00,
            0.08,
            0.20,
            0.50,
            0.45,
            11.23,
            21_000.0,
        ),
        (
            "[FS] T 2, linha neutra na alma",
            25.0,
            0.45,
            0.07,
            0.18,
            0.30,
            0.25,
            12.20,
            11_200.0,
        ),
        // O As publicado vem de tabela arredondada e não fecha o Md de 1.890:
        // com x = 0,8 cm, As·fyd·(d − 0,4x) dá 1.866,7 kN·cm.
        (
            "[FS] T 3, nervura",
            30.0,
            0.60,
            0.04,
            0.10,
            0.29,
            0.265,
            1.64,
            1.64 * 50.0 / 1.15 * (26.5 - 0.4 * 0.8),
        ),
        (
            "[FS] T 4, mesa comprimida",
            20.0,
            2.00,
            0.08,
            0.20,
            0.85,
            0.80,
            25.20,
            1.4 * 60_431.0,
        ),
        (
            "[FS] T 5",
            30.0,
            1.20,
            0.08,
            0.20,
            0.50,
            0.45,
            20.80,
            1.4 * 27_875.0,
        ),
    ] {
        near(
            name,
            moment(
                fck,
                tee(bf, hf, bw, h),
                row(2, area, [0.035, bw - 0.035], h - d),
            ),
            md,
            BENDING,
        );
    }
}

/// Exemplo do ábaco: 20 × 40 cm, C25, ν = 0,60, μx = 0,15 e μy = 0,20.
/// Procura o ω que esgota a seção e compara com o lido pelos autores.
#[test]
fn oblique_bending_matches_the_solved_abacus_example() {
    let (m, s) = (concrete(25.0), steel());
    let (hx, hy, fcd) = (0.20, 0.40, 25.0e6 / 1.4);
    let ac_fcd = hx * hy * fcd;
    for (name, per_face, published) in [
        ("[AP] 14A, dez barras por face", 10, 1.07),
        ("[AP] 16A, três barras por face", 3, 0.87),
    ] {
        let use_of = |omega: f64| {
            let area = omega * ac_fcd / (500.0e6 / 1.15);
            // As barras correm ao longo de hy, a d'x = 0,2·hx da face.
            let mut bars = Vec::new();
            for y in [0.04, hx - 0.04] {
                let one = row(per_face, area * 1.0e4 / 2.0, [0.04, hy - 0.04], 0.0);
                bars.extend(one.into_iter().map(|b| Bar {
                    y_m: y,
                    z_m: b.y_m,
                    ..b
                }));
            }
            let section = Section::new(
                SectionGeometry {
                    outline_m: rectangle(hx, hy),
                    openings_m: vec![],
                    bars,
                    deduct_bar_area: false,
                },
                &m,
                &s,
            )
            .unwrap();
            // Mxd flete ao longo de hx (Mz aqui) e Myd ao longo de hy.
            section
                .capacity(Forces {
                    n: -0.60 * ac_fcd,
                    my: 0.20 * ac_fcd * hy,
                    mz: 0.15 * ac_fcd * hx,
                })
                .unwrap()
                .utilisation
        };
        let (mut a, mut b) = (0.2, 1.4);
        for _ in 0..40 {
            let w = (a + b) / 2.0;
            if use_of(w) > 1.0 { a = w } else { b = w }
        }
        near(name, (a + b) / 2.0, published, ABACUS);
    }
}

/// Pilar de 60 × 20 cm, C35, dez barras de 4,80 cm² a 4 cm da face.
/// z local corre nos 20 cm e y nos 60 cm.
fn slender_bars() -> Vec<Bar> {
    let mut bars = row(5, 24.0, [0.04, 0.56], 0.04);
    bars.extend(row(5, 24.0, [0.04, 0.56], 0.16));
    bars
}

fn slender<'a>(m: &'a ConcreteMaterial, s: &'a SteelMaterial, phi: f64) -> Section<'a> {
    let geometry = SectionGeometry {
        outline_m: rectangle(0.6, 0.2),
        openings_m: vec![],
        bars: slender_bars(),
        deduct_bar_area: false,
    };
    let mut section = Section::new(geometry, m, s).unwrap();
    section.creep = 1.0 + phi;
    section
}

/// Figuras A-3 e A-4: as curvaturas de até 120/km mostram o diagrama já com a
/// fluência, φ = 2, também nas deformações últimas.
#[test]
fn ultimate_moments_of_the_slender_column_match_pastore() {
    let (m, s) = (concrete(35.0), steel());
    let section = slender(&m, &s, 2.0);
    let at = |my: f64, mz: f64| {
        section
            .capacity(Forces {
                n: -900.0e3,
                my,
                mz,
            })
            .unwrap()
    };
    near(
        "[MP] momento último na menor dimensão (kN·m)",
        at(1.0e3, 0.0).resistance.my / 1.0e3,
        182.53,
        ULTIMATE,
    );
    near(
        "[MP] momento último na maior dimensão (kN·m)",
        at(0.0, 1.0e3).resistance.mz / 1.0e3,
        503.74,
        ULTIMATE,
    );
}

/// Método geral de Pastore com o momento mínimo constante em cada eixo. O
/// valor publicado a 45° é o ponto da elipse entre os dois totais.
#[test]
fn slender_column_matches_the_general_method_of_pastore() {
    let (m, s) = (concrete(35.0), steel());
    // (nome, le, φ, total em x, total em y, a 45°)
    for (name, length, phi, x, y, oblique) in [
        ("λ = 90, φ = 0", 5.196, 0.0, None, None, Some(27.79)),
        ("λ = 90, φ = 2", 5.196, 2.0, None, None, Some(32.89)),
        (
            "λ = 115, φ = 2",
            6.64,
            2.0,
            Some(81.55),
            Some(32.94),
            Some(43.19),
        ),
        ("λ = 140, φ = 2", 8.083, 2.0, None, None, None),
    ] {
        let section = slender(&m, &s, phi);
        let total = |first: [f64; 2]| {
            refined(&|_| &section, -900.0e3, &between(first, first), [length; 2])
                .map(|r| r.forces.my.hypot(r.forces.mz) / 1.0e3)
        };
        let (weak, strong) = (total([18.90e3, 0.0]), total([0.0, 29.70e3]));
        let Some(oblique) = oblique else {
            assert_eq!(weak.unwrap_err().code, "column_unstable", "{name}");
            println!("[MP] {name}: sem equilíbrio nos dois");
            continue;
        };
        let (weak, strong) = (weak.unwrap(), strong.unwrap());
        for (axis, value, published) in [("menor dimensão", weak, x), ("maior dimensão", strong, y)]
        {
            if let Some(p) = published {
                near(
                    &format!("[MP] {name}, {axis} (kN·m)"),
                    value,
                    p,
                    GENERAL_METHOD,
                );
            }
        }
        let ellipse = (0.5 / (weak * weak) + 0.5 / (strong * strong))
            .sqrt()
            .recip();
        near(
            &format!("[MP] {name}, a 45° (kN·m)"),
            ellipse,
            oblique,
            GENERAL_METHOD,
        );
    }
}

/// Curvatura dupla nos dois eixos: o publicado é 30,00 na extremidade, até
/// com λ = 140, onde os métodos aproximados amplificam.
#[test]
fn oblique_double_curvature_is_governed_by_the_end() {
    let (m, s) = (concrete(35.0), steel());
    let section = slender(&m, &s, 2.0);
    for (name, length) in [("λ = 90", 5.196), ("λ = 115", 6.64), ("λ = 140", 8.083)] {
        let r = refined(
            &|_| &section,
            -900.0e3,
            &between([21.21e3; 2], [-21.21e3; 2]),
            [length; 2],
        )
        .unwrap();
        near(
            &format!("[MP] {name}, curvatura dupla (kN·m)"),
            r.forces.my.hypot(r.forces.mz) / 1.0e3,
            30.0,
            0.001,
        );
        assert!(
            r.fraction == 0.0 || r.fraction == 1.0,
            "{name}: {}",
            r.fraction
        );
    }
}

/// Exemplo 1 pelo pilar padrão com curvatura aproximada: 72,41 kN·m a 17,0°.
#[test]
fn approximate_curvature_matches_pastore() {
    let method = CurvatureMethod {
        numerator: c(0.005),
        offset: c(0.5),
        maximum: c(0.005),
        shape: c(10.0),
        uniform_moment: [c(0.6), c(0.4), c(0.4)],
        maximum_slenderness: c(90.0),
    };
    let weak = method.equivalent(21.21, -21.21) + method.second_order(900.0, 5.196, 0.20, 3_000.0);
    near(
        "[MP] curvatura aproximada (kN·m)",
        weak.hypot(21.21),
        72.41,
        ULTIMATE,
    );
    near(
        "[MP] direção (graus)",
        (21.21 / weak).atan().to_degrees(),
        17.0,
        ULTIMATE,
    );
}

/// Seção circular como polígono de 256 lados contra faixas com a corda exata,
/// escritas aqui. Não é exemplo publicado.
#[test]
fn circular_section_matches_exact_chords() {
    let (radius, cover, area, n) = (0.25_f64, 0.05, 2.5e-4_f64, 1.0e6);
    let ring = |count: usize, r: f64| {
        (0..count)
            .map(move |i| (i as f64 * std::f64::consts::TAU / count as f64).sin_cos())
            .map(move |(s, c)| [r * c, r * s])
    };
    let bars: Vec<Bar> = ring(8, radius - cover)
        .map(|p| Bar {
            y_m: p[0],
            z_m: p[1],
            diameter_m: (4.0 * area / std::f64::consts::PI).sqrt(),
        })
        .collect();
    let (fc, fy) = (0.85 * 25.0e6 / 1.4, 500.0e6 / 1.15);
    // Face comprimida em z = R; x é a profundidade da linha neutra.
    let forces = |x: f64| {
        let d = bars.iter().map(|b| radius - b.z_m).fold(0.0, f64::max);
        let k = (0.0035 / x).min(0.01 / (d - x).max(1.0e-9));
        let (mut f, mut m) = (0.0, 0.0);
        let strips = 20_000;
        for i in 0..strips {
            let depth = (i as f64 + 0.5) * 2.0 * radius / strips as f64;
            let z = radius - depth;
            let e = (k * (x - depth)).max(0.0);
            let stress = if e >= 0.002 {
                fc
            } else {
                fc * (1.0 - (1.0 - e / 0.002).powi(2))
            };
            let part =
                stress * 2.0 * (radius * radius - z * z).sqrt() * 2.0 * radius / strips as f64;
            f += part;
            m += part * z;
        }
        for b in &bars {
            let part = (210.0e9 * k * (x - radius + b.z_m)).clamp(-fy, fy) * area;
            f += part;
            m += part * b.z_m;
        }
        (f, m)
    };
    let (mut a, mut b) = (0.02, 2.0 * radius);
    for _ in 0..60 {
        let x = (a + b) / 2.0;
        if forces(x).0 < n { a = x } else { b = x }
    }
    let (m, s) = (concrete(25.0), steel());
    let outline_m = ring(256, radius).collect();
    let section = Section::new(
        SectionGeometry {
            outline_m,
            openings_m: vec![],
            bars: bars.clone(),
            deduct_bar_area: false,
        },
        &m,
        &s,
    )
    .unwrap();
    // My positivo traciona +z: a compressão em z = R pede My negativo.
    let value = -section
        .capacity(Forces {
            n: -n,
            my: -1.0e3,
            mz: 0.0,
        })
        .unwrap()
        .resistance
        .my;
    near(
        "circular (kN·m)",
        value / 1.0e3,
        forces((a + b) / 2.0).1 / 1.0e3,
        5.0e-4,
    );
}

fn shear(strut: f64, fctd: f64, angle: f64) -> ShearModel {
    ShearModel {
        strut_factor: c(strut),
        concrete_factor: c(0.6),
        tensile_strength_pa: c(fctd),
        strut_angle_deg: c(angle),
        lever_arm_ratio: c(0.9),
        maximum_stirrup_stress_pa: c(435.0e6),
        minimum_ratio: c(0.0),
        spacing_low: [c(0.6), c(0.3)],
        spacing_high: [c(0.3), c(0.2)],
        spacing_change: c(0.67),
    }
}

#[test]
fn shear_and_torsion_match_bastos() {
    // (nome, fck, b, h, d, c1, θ, fctd, V, T, VRd2, Vc0, TRd2, A90/s, Asl/ue)
    for (name, fck, b, h, d, c1, angle, fctd, v, t, vrd2, vc0, trd2, a90, asl) in [
        (
            "[TV] 1", 25.0, 0.35, 0.50, 0.46, 0.041_25, 38.0_f64, 1.282e6, 83.4, 68.08, 679.5,
            123.9, 77.97, 0.0612, 0.1002,
        ),
        (
            "[TV] 2", 30.0, 0.19, 0.40, 0.36, 0.039_25, 45.0, 1.448e6, 62.9, 14.36, 348.8, 59.5,
            21.50, 0.0463, 0.0463,
        ),
        (
            "[TV] 3", 35.0, 0.19, 0.60, 0.56, 0.039_25, 45.0, 1.605e6, 89.6, 22.62, 617.1, 102.1,
            45.008, 0.0447, 0.0447,
        ),
    ] {
        let av2 = 1.0 - fck / 250.0;
        let theta = angle.to_radians();
        let model = shear(0.54 * av2 * theta.sin() * theta.cos(), fctd, angle);
        let torsion = TorsionModel {
            kind: TorsionKind::Equilibrium {},
            strut_factor: c(0.5 * av2),
            interaction_limit: c(1.0),
            minimum_wall_ratio: c(2.0),
            thin_wall_ratio: Some(c(1.0)),
        };
        let web = Web {
            width_m: b,
            height_m: h,
            effective_depth_m: d,
            corner_distance_m: c1,
            concrete_pa: fck * 1.0e6 / 1.4,
            steel_pa: 500.0e6 / 1.15,
        };
        let r = resolve(&web, &model, Some(&torsion), v * 1.0e3, t * 1.0e3);
        let wall = tube(&web, Some(&torsion));
        assert!(wall.covered, "{name}");
        let ue = wall.perimeter_m;
        near(
            &format!("{name} VRd2 (kN)"),
            r.strut_shear_n / 1.0e3,
            vrd2,
            TRUSS,
        );
        near(
            &format!("{name} Vc0 (kN)"),
            r.concrete_shear_n / 1.0e3,
            vc0,
            TRUSS,
        );
        near(
            &format!("{name} TRd2 (kN·m)"),
            r.strut_torsion_nm / 1.0e3,
            trd2,
            TRUSS,
        );
        near(
            &format!("{name} A90/s (cm²/cm)"),
            r.torsion_steel_m2_per_m * 100.0,
            a90,
            TRUSS,
        );
        near(
            &format!("{name} Asl/ue (cm²/cm)"),
            r.torsion_tension_n / web.steel_pa / ue * 100.0,
            asl,
            TRUSS,
        );
    }
}
