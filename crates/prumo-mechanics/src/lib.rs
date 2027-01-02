#![forbid(unsafe_code)]
//! Pure mechanics of the physically nonlinear analysis (PRU-027): uniaxial
//! laws and their validation, fiber sections and the moment-curvature study.
//! Used by the domain (validation of the declared hypotheses) and by the
//! solver (evaluation), so the domain does not depend on the solver.
pub mod combinations;
pub mod concrete;
pub mod concrete_beam;
pub mod concrete_column;
pub mod constitutive;
pub mod cracking;
pub mod declared;
pub mod deflection;
pub mod detailing;
pub mod fiber;
pub mod gust;
pub mod punching;
pub mod repeated;
pub mod seismic;
pub mod slab;
pub mod stability;
pub mod strut_tie;
pub mod thermal;
pub mod time_dependent;
pub mod tunnel;
pub mod verification;
pub mod wind;

/// Limits of the declared hypotheses, shared by the domain and the solver.
pub mod limits {
    pub const MAX_LAWS: usize = 1_000;
    pub const MAX_SECTIONS: usize = 1_000;
    pub const MAX_ELEMENTS_PER_MEMBER: u32 = 1_000;
    pub const MAX_INTEGRATION_POINTS: u32 = 5;
    pub const MAX_SOURCE_CHARACTERS: usize = 2_000;

    /// Checks of a fiber member shared by the domain (when the hypothesis is
    /// edited) and the engine (when it is analysed): one implementation, the
    /// same codes. `truss`: axial-only member; `released`: some end degree
    /// is not continuous. Returns (code, message) pairs.
    pub fn fiber_member_errors(
        truss: bool,
        elements: u32,
        integration_points: u32,
        released: bool,
    ) -> Vec<(&'static str, String)> {
        let mut out = Vec::new();
        let min_points = if truss { 1 } else { 2 };
        if !(1..=MAX_ELEMENTS_PER_MEMBER).contains(&elements)
            || !(min_points..=MAX_INTEGRATION_POINTS).contains(&integration_points)
        {
            out.push(("invalid_nonlinear_discretization", format!("1 a {MAX_ELEMENTS_PER_MEMBER} subelementos e 2 a {MAX_INTEGRATION_POINTS} pontos de Gauss (1 admitido em treliça).")));
            return out;
        }
        if truss && elements > 1 {
            out.push(("truss_subdivision_mechanism", "treliça subdividida teria nós internos sem rigidez transversal (mecanismo); use um subelemento ou nós do modelo.".into()));
        }
        if released {
            out.push(("nonlinear_member_release_pending", "liberações e molas de extremidade em barra de fibras ainda não são suportadas; declare a ligação por mola não linear ou outra barra.".into()));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::limits::fiber_member_errors;

    fn codes(truss: bool, elements: u32, points: u32, released: bool) -> Vec<&'static str> {
        fiber_member_errors(truss, elements, points, released)
            .into_iter()
            .map(|(code, _)| code)
            .collect()
    }

    #[test]
    fn member_discretization_rules() {
        assert!(codes(false, 4, 2, false).is_empty());
        assert!(codes(true, 1, 1, false).is_empty());
        assert_eq!(
            codes(false, 4, 1, false),
            ["invalid_nonlinear_discretization"]
        );
        assert_eq!(
            codes(false, 0, 3, false),
            ["invalid_nonlinear_discretization"]
        );
        assert_eq!(codes(true, 2, 1, false), ["truss_subdivision_mechanism"]);
        assert_eq!(
            codes(false, 2, 3, true),
            ["nonlinear_member_release_pending"]
        );
    }
}
