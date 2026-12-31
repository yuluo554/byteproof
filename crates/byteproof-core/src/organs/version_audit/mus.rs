//! MUS (minimal unsatisfiable subset): 1:1 port of \`mus.py\`.

use super::semver_core;

#[derive(Clone, Debug)]
pub struct MUSRequester {
    pub id: String,
    pub range: String,
}

pub struct MusResult {
    pub minimal_sets: Vec<Vec<MUSRequester>>,
    pub minimal: Vec<MUSRequester>,
    pub degraded: bool,
    pub reason: Option<String>,
}

fn is_satisfiable_idx(
    indices: &[usize],
    requesters: &[MUSRequester],
    candidates: &[String],
) -> bool {
    candidates.iter().any(|v| {
        indices
            .iter()
            .all(|&i| semver_core::satisfies(Some(v), &requesters[i].range))
    })
}

struct Combs {
    n: usize,
    k: usize,
    idx: Vec<usize>,
    first: bool,
    done: bool,
}

impl Combs {
    fn new(n: usize, k: usize) -> Combs {
        if k > n {
            return Combs {
                n,
                k,
                idx: Vec::new(),
                first: false,
                done: true,
            };
        }
        Combs {
            n,
            k,
            idx: (0..k).collect(),
            first: true,
            done: false,
        }
    }

    fn next(&mut self) -> Option<Vec<usize>> {
        if self.done {
            return None;
        }
        if self.first {
            self.first = false;
            return Some(self.idx.clone());
        }
        let mut i = self.k;
        loop {
            if i == 0 {
                self.done = true;
                return None;
            }
            i -= 1;
            if self.idx[i] < self.n - self.k + i {
                self.idx[i] += 1;
                for j in (i + 1)..self.k {
                    self.idx[j] = self.idx[j - 1] + 1;
                }
                return Some(self.idx.clone());
            }
        }
    }
}

pub fn find_minimal_conflict_set(
    requesters: &[MUSRequester],
    candidates: &[String],
    max_requesters: usize,
) -> MusResult {
    let total = requesters.len();

    let singles: Vec<usize> = (0..total)
        .filter(|&i| {
            !candidates
                .iter()
                .any(|v| semver_core::satisfies(Some(v), &requesters[i].range))
        })
        .collect();
    if !singles.is_empty() {
        let minimal_sets: Vec<Vec<MUSRequester>> = singles
            .iter()
            .map(|&i| vec![requesters[i].clone()])
            .collect();
        let minimal = minimal_sets[0].clone();
        return MusResult {
            minimal_sets,
            minimal,
            degraded: false,
            reason: None,
        };
    }

    if total > max_requesters {
        let mut core: Vec<usize> = (0..total).collect();
        for r_idx in 0..total {
            let smaller: Vec<usize> = core.iter().cloned().filter(|x| *x != r_idx).collect();
            if !smaller.is_empty() && !is_satisfiable_idx(&smaller, requesters, candidates) {
                core = smaller;
            }
        }
        let mut minimal: Vec<MUSRequester> = core.iter().map(|&i| requesters[i].clone()).collect();
        minimal.sort_by(|a, b| a.id.cmp(&b.id));
        return MusResult {
            minimal_sets: vec![minimal.clone()],
            minimal,
            degraded: true,
            reason: Some("requesters > max".to_string()),
        };
    }

    for k in 2..=total {
        let mut found: Vec<Vec<usize>> = Vec::new();
        let mut combos = Combs::new(total, k);
        while let Some(subset) = combos.next() {
            if is_satisfiable_idx(&subset, requesters, candidates) {
                continue;
            }
            let mut minimal = true;
            for idx in 0..k {
                let smaller: Vec<usize> = subset
                    .iter()
                    .enumerate()
                    .filter(|(j, _)| *j != idx)
                    .map(|(_, &x)| x)
                    .collect();
                if !is_satisfiable_idx(&smaller, requesters, candidates) {
                    minimal = false;
                    break;
                }
            }
            if minimal {
                found.push(subset);
            }
        }
        if !found.is_empty() {
            let mut sorted_found: Vec<Vec<MUSRequester>> = found
                .into_iter()
                .map(|s| {
                    let mut v: Vec<MUSRequester> =
                        s.iter().map(|&i| requesters[i].clone()).collect();
                    v.sort_by(|a, b| a.id.cmp(&b.id));
                    v
                })
                .collect();
            sorted_found.sort_by(|a, b| {
                let ka: Vec<&str> = a.iter().map(|r| r.id.as_str()).collect();
                let kb: Vec<&str> = b.iter().map(|r| r.id.as_str()).collect();
                ka.cmp(&kb)
            });
            let minimal = sorted_found[0].clone();
            return MusResult {
                minimal_sets: sorted_found,
                minimal,
                degraded: false,
                reason: None,
            };
        }
    }

    MusResult {
        minimal_sets: vec![requesters.to_vec()],
        minimal: requesters.to_vec(),
        degraded: false,
        reason: Some("fallback: full set".to_string()),
    }
}
