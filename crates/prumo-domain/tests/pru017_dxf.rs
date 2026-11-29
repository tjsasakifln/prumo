use prumo_domain::canonical::hash_bytes;
use prumo_domain::dxf_reference::{MAX_DXF_BYTES, parse_dxf_reference};

const REFERENCE: &[u8] = include_bytes!("fixtures/pru017-ezdxf-reference.dxf");

fn minimal(section: &str, body: &str) -> String {
    format!("0\nSECTION\n2\n{section}\n{body}0\nENDSEC\n")
}

fn drawing(header: &str, blocks: &str, model: &str) -> String {
    format!(
        "{}{}{}0\nEOF\n",
        minimal("HEADER", header),
        minimal("BLOCKS", blocks),
        minimal("ENTITIES", model),
    )
}

fn xyz(actual: [f64; 3], expected: [f64; 3]) {
    for (a, b) in actual.into_iter().zip(expected) {
        assert!((a - b).abs() <= 1e-10, "{a} != {b}");
    }
}

#[test]
fn external_dxf_reopens_with_layers_nested_placement_units_and_omissions() {
    let parsed = parse_dxf_reference(REFERENCE).unwrap();
    assert_eq!(parsed.sha256, hash_bytes(REFERENCE));
    assert_eq!(
        parsed.sha256,
        "e55f486c2e65b66b85a656f999befb1b5c3025907e875d42b79197814059356a"
    );
    assert_eq!(parsed, parse_dxf_reference(REFERENCE).unwrap());
    assert_eq!(parsed.units.insunits_code, Some(4));
    assert_eq!(parsed.units.metres_per_unit, Some(0.001));
    let layer = |name| parsed.layers.iter().find(|l| l.name == name).unwrap();
    assert!(layer("DESLIGADA").off);
    assert!(layer("CONGELADA").frozen);
    assert!(layer("ESTRUTURA").declared);

    let mut lines = parsed.traces.iter();
    let beam = lines.next().unwrap();
    assert_eq!(beam.layer, "ESTRUTURA");
    assert!(beam.visible);
    xyz(beam.a, [2000.0, 3000.0, 0.0]);
    xyz(beam.b, [2000.0, 3200.0, 0.0]);
    let known_distance_m = (beam.b[1] - beam.a[1]) * parsed.units.metres_per_unit.unwrap();
    assert!((known_distance_m - 0.2).abs() <= 1e-12);
    let disabled = lines.next().unwrap();
    assert_eq!(disabled.layer, "DESLIGADA");
    assert!(!disabled.visible);
    xyz(disabled.b, [1700.0, 3000.0, 0.0]);
    let frozen = lines.next().unwrap();
    assert_eq!(frozen.layer, "CONGELADA");
    assert!(!frozen.visible);

    // Even a child on a separate layer remains hidden under the switched-off parent.
    assert!(lines.by_ref().take(3).all(|trace| !trace.visible));
    let hidden = lines.next().unwrap();
    assert_eq!(hidden.layer, "ESTRUTURA");
    assert!(!hidden.visible);
    let contour: Vec<_> = lines.collect();
    assert_eq!(contour.len(), 3);
    assert!(contour.iter().all(|trace| trace.visible));
    xyz(contour[0].a, [0.0, 0.0, 0.0]);
    xyz(contour[2].a, [1000.0, 1000.0, 0.0]);
    xyz(contour[2].b, contour[0].a);
    assert_eq!(parsed.omissions.get("LWPOLYLINE_CURVA_OU_OCS"), Some(&1));
    assert_eq!(parsed.omissions.get("CIRCLE"), Some(&1));
    assert_eq!(parsed.omissions.get("ESPACO_DE_PAPEL"), Some(&1));
    let ids: std::collections::BTreeSet<_> = parsed.traces.iter().map(|trace| trace.id).collect();
    assert_eq!(ids.len(), parsed.traces.len());
}

#[test]
fn missing_declared_and_unknown_units_never_get_an_inferred_scale() {
    // Source Z coordinates may be omitted for planar LINE.
    let line = "0\nLINE\n10\n0\n20\n0\n11\n10\n21\n0\n";
    let values = [
        ("", None),
        ("9\n$MEASUREMENT\n70\n1\n", None),
        ("9\n$INSUNITS\n70\n0\n", Some(0)),
        ("9\n$INSUNITS\n70\n65535\n", Some(65535)),
    ];
    for (header, code) in values {
        let text = drawing(header, "", line);
        let parsed = parse_dxf_reference(text.as_bytes()).unwrap();
        assert_eq!(parsed.units.insunits_code, code);
        assert_eq!(parsed.units.metres_per_unit, None);
        xyz(parsed.traces[0].b, [10.0, 0.0, 0.0]);
    }
    let malformed = drawing("9\n$INSUNITS\n70\nnot a unit\n", "", line);
    assert!(parse_dxf_reference(malformed.as_bytes()).is_err());
}

#[test]
fn malformed_records_external_blocks_and_recursive_expansion_are_explicit() {
    const INSERT: &str = "0\nINSERT\n2\nB\n10\n0\n20\n0\n";
    const BLOCK: &str = "0\nBLOCK\n2\nB\n70\n0\n10\n0\n20\n0\n";
    const ENDBLK: &str = "0\nENDBLK\n";
    assert!(parse_dxf_reference(drawing("", "", INSERT).as_bytes()).is_err());
    let cycle = drawing("", &format!("{BLOCK}{INSERT}{ENDBLK}"), INSERT);
    assert!(
        parse_dxf_reference(cycle.as_bytes())
            .unwrap_err()
            .to_string()
            .contains("ciclo")
    );

    // Imported paths are inert. Even a local-looking xref is not opened.
    let external = drawing(
        "",
        &format!("{BLOCK}1\n/path/arquivo-que-nao-deve-ser-aberto.dxf\n{ENDBLK}"),
        INSERT,
    );
    let external = parse_dxf_reference(external.as_bytes()).unwrap();
    assert!(external.traces.is_empty());
    assert_eq!(external.omissions.get("BLOCO_EXTERNO"), Some(&1));

    let non_finite = "0\nLINE\n10\nNaN\n20\n0\n11\n10\n21\n0\n";
    assert!(parse_dxf_reference(drawing("", "", non_finite).as_bytes()).is_err());
    assert!(parse_dxf_reference(b"0\nSECTION\n2\nENTITIES\n0\nEOF\n").is_err());
    assert!(parse_dxf_reference(b"0\nSECTION\n0\nENDSEC").is_err());
    assert!(parse_dxf_reference(b"AutoCAD Binary DXF\r\n\x1a\0").is_err());
    assert!(parse_dxf_reference(&vec![b' '; MAX_DXF_BYTES + 1]).is_err());
}

#[test]
fn rejects_array_and_nonworld_ocs_as_omissions_and_bounds_expand_by_segments() {
    let entities = concat!(
        "0\nINSERT\n2\nB\n10\n0\n20\n0\n70\n2\n",
        "0\nINSERT\n2\nB\n10\n0\n20\n0\n230\n-1\n",
    );
    let parsed = parse_dxf_reference(drawing("", "", entities).as_bytes()).unwrap();
    assert_eq!(parsed.omissions.get("INSERT_MATRIZ_OU_OCS"), Some(&2));
    let line = "0\nLINE\n10\n0\n20\n0\n11\n10\n21\n0\n";
    let repeated = drawing("", "", &line.repeat(2001));
    assert!(
        parse_dxf_reference(repeated.as_bytes())
            .unwrap_err()
            .to_string()
            .contains("2.000")
    );
}

#[test]
fn negative_and_nested_scales_preserve_the_same_local_geometry() {
    let blocks = concat!(
        "0\nBLOCK\n2\nLOCAL\n70\n0\n10\n5\n20\n8\n30\n1\n",
        "0\nLINE\n10\n6\n20\n10\n30\n4\n11\n7\n21\n10\n31\n4\n",
        "0\nENDBLK\n",
        "0\nBLOCK\n2\nPAI\n10\n1\n20\n2\n",
        "0\nINSERT\n2\nLOCAL\n10\n100\n20\n200\n30\n9\n41\n-1\n42\n2\n43\n-2\n",
        "0\nENDBLK\n",
    );
    let model = "0\nINSERT\n2\nPAI\n10\n10\n20\n20\n30\n77\n41\n2\n42\n3\n50\n90\n";
    let result = parse_dxf_reference(drawing("", blocks, model).as_bytes()).unwrap();
    assert_eq!(result.traces.len(), 1);
    xyz(result.traces[0].a, [-596.0, 216.0, 80.0]);
    xyz(result.traces[0].b, [-596.0, 214.0, 80.0]);
}

#[test]
fn remote_base_is_subtracted_before_scaling_so_the_local_dimension_survives() {
    let start = 9e8_f64;
    let finish = start.next_up();
    let block = format!(
        "0\nBLOCK\n2\nBASE\n10\n{start}\n20\n0\n0\nLINE\n10\n{start}\n20\n0\n11\n{finish:.17}\n21\n0\n0\nENDBLK\n"
    );
    let model = "0\nINSERT\n2\nBASE\n10\n2\n20\n3\n41\n1000000\n50\n90\n";
    let parsed = parse_dxf_reference(drawing("", &block, model).as_bytes()).unwrap();
    let trace = &parsed.traces[0];
    xyz(trace.a, [2.0, 3.0, 0.0]);
    xyz(trace.b, [2.0, 3.0 + (finish - start) * 1e6, 0.0]);
}
