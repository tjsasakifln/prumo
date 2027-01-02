//! PRU-051: detalhamento de barras longitudinais ao longo de uma linha de
//! vigas. Barras na mesma posição da seção que se sobrepõem formam emendas;
//! com transpasse suficiente, a cadeia conta como barra contínua. Cada ponta
//! livre de cadeia perde o comprimento de ancoragem (reduzido por gancho)
//! antes de a barra contar como efetiva; no trecho de ancoragem a força
//! que a barra pode levar cresce linearmente da ponta até o fim de lb.
use std::f64::consts::PI;

#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub index: usize,
    pub diameter_m: f64,
    pub start_m: f64,
    pub end_m: f64,
    /// Extensão de gancho em cada ponta (0 sem gancho).
    pub hooks_m: [f64; 2],
}

#[derive(Clone, Debug, PartialEq)]
pub struct Lap {
    /// Barras da emenda, na ordem.
    pub pieces: [usize; 2],
    pub start_m: f64,
    pub end_m: f64,
    pub required_m: f64,
}

impl Lap {
    pub fn length(&self) -> f64 {
        self.end_m - self.start_m
    }
    pub fn middle(&self) -> f64 {
        (self.start_m + self.end_m) / 2.0
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Chain {
    pub pieces: Vec<usize>,
    pub start_m: f64,
    pub end_m: f64,
    /// Trecho em que a cadeia está ancorada e conta como efetiva.
    pub effective: Option<[f64; 2]>,
    /// Comprimento de ancoragem em cada ponta livre (reduzido por gancho).
    pub anchor_m: [f64; 2],
}

impl Chain {
    /// Fração da força de escoamento que a cadeia pode levar em x:
    /// linear de zero na ponta até 1 ao fim do comprimento de ancoragem.
    pub fn developed(&self, x: f64) -> f64 {
        if x < self.start_m || x > self.end_m {
            return 0.0;
        }
        let a = (x - self.start_m) / self.anchor_m[0];
        let b = (self.end_m - x) / self.anchor_m[1];
        a.min(b).clamp(0.0, 1.0)
    }

    /// Menor bitola das barras da cadeia presentes em x (na emenda, a
    /// menor das duas): é a que limita a força transmitida.
    pub fn diameter_at(&self, pieces: &[Piece], x: f64) -> Option<f64> {
        pieces
            .iter()
            .filter(|p| self.pieces.contains(&p.index) && p.start_m <= x && p.end_m >= x)
            .map(|p| p.diameter_m)
            .reduce(f64::min)
    }
}

/// Parâmetros de ancoragem: lb = φ/4·fyd/fbd; com gancho de extensão
/// pelo menos `minimum_hook_diameters`·φ, `hook_factor`·lb; transpasse
/// mínimo `lap_factor`·lb.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchorage {
    pub steel_pa: f64,
    pub bond_pa: f64,
    pub hook_factor: f64,
    pub lap_factor: f64,
    pub minimum_hook_diameters: f64,
}

impl Anchorage {
    pub fn length(&self, diameter_m: f64) -> f64 {
        diameter_m / 4.0 * self.steel_pa / self.bond_pa
    }
    /// O gancho só reduz a ancoragem com a extensão mínima declarada.
    pub fn hooked(&self, diameter_m: f64, hook_m: f64) -> bool {
        hook_m > 0.0 && hook_m >= self.minimum_hook_diameters * diameter_m * (1.0 - 1.0e-9)
    }
    pub fn at_end(&self, diameter_m: f64, hook_m: f64) -> f64 {
        let lb = self.length(diameter_m);
        if self.hooked(diameter_m, hook_m) {
            self.hook_factor * lb
        } else {
            lb
        }
    }
}

/// Cadeias e emendas das barras de uma mesma posição.
pub fn chains(pieces: &[Piece], a: &Anchorage) -> (Vec<Chain>, Vec<Lap>) {
    let mut order: Vec<&Piece> = pieces.iter().collect();
    order.sort_by(|x, y| x.start_m.total_cmp(&y.start_m));
    let mut out: Vec<(Vec<&Piece>, f64, f64)> = Vec::new();
    let mut laps = Vec::new();
    for p in order {
        if let Some((chain, _, end)) = out.last_mut()
            && p.start_m < *end
        {
            let last = *chain.last().unwrap_or(&p);
            let lap = Lap {
                pieces: [last.index, p.index],
                start_m: p.start_m,
                end_m: end.min(p.end_m),
                required_m: a.lap_factor * a.length(last.diameter_m.max(p.diameter_m)),
            };
            let enough = lap.length() >= lap.required_m;
            laps.push(lap);
            if enough {
                chain.push(p);
                *end = end.max(p.end_m);
                continue;
            }
        }
        out.push((vec![p], p.start_m, p.end_m));
    }
    let chains = out
        .into_iter()
        .map(|(c, start, end)| {
            let first = c
                .iter()
                .min_by(|x, y| x.start_m.total_cmp(&y.start_m))
                .unwrap();
            let last = c.iter().max_by(|x, y| x.end_m.total_cmp(&y.end_m)).unwrap();
            let anchor_m = [
                a.at_end(first.diameter_m, first.hooks_m[0]),
                a.at_end(last.diameter_m, last.hooks_m[1]),
            ];
            let s = start + anchor_m[0];
            let e = end - anchor_m[1];
            Chain {
                pieces: c.iter().map(|p| p.index).collect(),
                start_m: start,
                end_m: end,
                effective: (e > s).then_some([s, e]),
                anchor_m,
            }
        })
        .collect();
    (chains, laps)
}

/// Primeiro ponto de [a, b] fora dos intervalos e fora dos trechos
/// dispensados; `None` quando tudo está coberto.
pub fn uncovered(intervals: &[[f64; 2]], excused: &[[f64; 2]], a: f64, b: f64) -> Option<f64> {
    let mut all: Vec<[f64; 2]> = intervals.iter().chain(excused).copied().collect();
    all.sort_by(|x, y| x[0].total_cmp(&y[0]));
    let tol = 1.0e-9 * (b - a).abs().max(1.0);
    let mut at = a;
    for i in &all {
        if i[0] > at + tol {
            break;
        }
        at = at.max(i[1]);
        if at >= b - tol {
            return None;
        }
    }
    (at < b - tol).then_some(at)
}

/// Comprimento de corte (m) e massa (kg) de uma barra reta com ganchos.
pub fn cut(p: &Piece, density_kg_m3: f64) -> (f64, f64) {
    let length = p.end_m - p.start_m + p.hooks_m[0] + p.hooks_m[1];
    (
        length,
        length * PI * p.diameter_m * p.diameter_m / 4.0 * density_kg_m3,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Anchorage = Anchorage {
        steel_pa: 400.0e6,
        bond_pa: 2.5e6,
        hook_factor: 0.7,
        lap_factor: 1.5,
        minimum_hook_diameters: 5.0,
    };

    fn piece(index: usize, start: f64, end: f64, hooks: [f64; 2]) -> Piece {
        Piece {
            index,
            diameter_m: 0.016,
            start_m: start,
            end_m: end,
            hooks_m: hooks,
        }
    }

    #[test]
    fn laps_chains_and_effective_lengths() {
        // lb = 0,016/4·400/2,5 = 0,64 m; transpasse 0,96 m.
        let lb = 0.64;
        assert!((A.length(0.016) - lb).abs() < 1e-12);
        // Emenda de 1,0 m: cadeia única, efetiva de lb a 8 − 0,7·lb.
        let (c, laps) = chains(
            &[piece(0, 0.0, 5.0, [0.0; 2]), piece(1, 4.0, 8.0, [0.0, 0.2])],
            &A,
        );
        assert_eq!(c.len(), 1);
        assert_eq!(laps.len(), 1);
        assert!((laps[0].length() - 1.0).abs() < 1e-12);
        assert!((laps[0].required_m - 1.5 * lb).abs() < 1e-12);
        let e = c[0].effective.unwrap();
        assert!((e[0] - lb).abs() < 1e-12 && (e[1] - (8.0 - 0.7 * lb)).abs() < 1e-12);
        // Emenda de 0,5 m: curta, duas cadeias, cada uma com as duas pontas.
        let (c, laps) = chains(
            &[piece(0, 0.0, 5.0, [0.0; 2]), piece(1, 4.5, 8.0, [0.0; 2])],
            &A,
        );
        assert_eq!(c.len(), 2);
        assert!(laps[0].length() < laps[0].required_m);
        assert!((c[0].effective.unwrap()[1] - (5.0 - lb)).abs() < 1e-12);
        assert!((c[1].effective.unwrap()[0] - (4.5 + lb)).abs() < 1e-12);
        // Desenvolvimento linear: metade de lb a partir da ponta reta, e o
        // gancho de 0,2 m (mais que 5φ = 0,08 m) encurta a outra ponta.
        let chain = &c[0];
        assert!((chain.developed(lb / 2.0) - 0.5).abs() < 1e-12);
        assert_eq!(chain.developed(-0.1), 0.0);
        let (c, _) = chains(
            &[piece(0, 0.0, 5.0, [0.0; 2]), piece(1, 4.0, 8.0, [0.0, 0.2])],
            &A,
        );
        assert!((c[0].developed(8.0 - 0.35 * lb) - 0.5).abs() < 1e-12);
        // Gancho de 0,05 m, abaixo de 5φ: não reduz a ancoragem.
        let (c, _) = chains(&[piece(0, 0.0, 5.0, [0.05, 0.0])], &A);
        assert!((c[0].effective.unwrap()[0] - lb).abs() < 1e-12);
        // Na emenda governa a menor bitola presente.
        let mut thin = piece(0, 0.0, 5.0, [0.0; 2]);
        thin.diameter_m = 0.008;
        let pieces = [thin, piece(1, 4.0, 8.0, [0.0; 2])];
        let (c, _) = chains(&pieces, &A);
        assert_eq!(c[0].diameter_at(&pieces, 2.0), Some(0.008));
        assert_eq!(c[0].diameter_at(&pieces, 4.5), Some(0.008));
        assert_eq!(c[0].diameter_at(&pieces, 6.0), Some(0.016));
        // Barra curta demais: sem trecho efetivo.
        let (c, _) = chains(&[piece(0, 0.0, 1.0, [0.0; 2])], &A);
        assert!(c[0].effective.is_none());
    }

    #[test]
    fn coverage_and_cut_length() {
        assert_eq!(uncovered(&[[0.0, 2.0], [2.0, 5.0]], &[], 0.5, 4.0), None);
        assert_eq!(
            uncovered(&[[0.0, 2.0], [3.0, 5.0]], &[], 0.5, 4.0),
            Some(2.0)
        );
        // Apoio dispensa o trecho [2, 3].
        assert_eq!(
            uncovered(&[[0.0, 2.0], [3.0, 5.0]], &[[1.9, 3.1]], 0.5, 4.0),
            None
        );
        assert_eq!(uncovered(&[[1.0, 5.0]], &[], 0.5, 4.0), Some(0.5));
        let (l, m) = cut(&piece(0, 0.0, 5.0, [0.2, 0.3]), 7850.0);
        assert!((l - 5.5).abs() < 1e-12);
        assert!((m - 5.5 * PI * 0.016 * 0.016 / 4.0 * 7850.0).abs() < 1e-9);
    }
}
