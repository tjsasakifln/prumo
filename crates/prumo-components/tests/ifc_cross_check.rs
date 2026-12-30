//! PRU-018: independent syntax reference. The Prumo STEP reader and the
//! upstream ruststep parser (already qualified in PRU-003) must agree on the
//! instance identities, entity names and attribute counts of the fixtures that
//! ruststep accepts (it does not decode string escapes).
use prumo_domain::ifc_import::step::{self, Instance, StepLimits};
use ruststep::ast::{EntityInstance, Exchange, Parameter};
use std::str::FromStr;

const A: &str = include_str!("../../prumo-domain/fixtures/ifc/fixture-a-ifc2x3-mm.ifc");

#[test]
fn prumo_reader_and_ruststep_agree_on_instances() {
    // ruststep rejects non-ASCII bytes; remove the descriptive comment only.
    let ascii: String = A
        .lines()
        .filter(|line| !line.starts_with("/*"))
        .map(|line| format!("{line}\n"))
        .collect();
    let exchange = Exchange::from_str(&ascii).expect("ruststep parses fixture A");
    let ours = step::parse(&ascii, StepLimits::default()).unwrap();
    let theirs: Vec<(u64, String, usize)> = exchange.data[0]
        .entities
        .iter()
        .map(|entity| match entity {
            EntityInstance::Simple { id, record } => (
                *id,
                record.name.clone(),
                match &record.parameter {
                    Parameter::List(items) => items.len(),
                    _ => usize::MAX,
                },
            ),
            EntityInstance::Complex { .. } => panic!("fixture has no complex instance"),
        })
        .collect();
    let mine: Vec<(u64, String, usize)> = ours
        .instances
        .iter()
        .map(|(id, instance)| match instance {
            Instance::Simple(record) => (*id, record.name.clone(), record.params.len()),
            Instance::Complex(_) => panic!("complex"),
        })
        .collect();
    let mut theirs = theirs;
    theirs.sort();
    assert_eq!(mine, theirs);
    assert_eq!(mine.len(), 97, "linhas de instância contadas no arquivo");
}
