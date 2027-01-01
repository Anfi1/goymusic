use std::collections::HashMap;
use std::mem;

struct MatchState<'a> {
    a: &'a [char],
    b: &'a [char],
    b2j: HashMap<char, Vec<usize>>,
    prev_len: Vec<usize>,
    curr_len: Vec<usize>,
    prev_used: Vec<usize>,
    curr_used: Vec<usize>,
}

impl<'a> MatchState<'a> {
    fn new(a: &'a [char], b: &'a [char]) -> Self {
        let mut b2j: HashMap<char, Vec<usize>> = HashMap::new();
        for (j, &ch) in b.iter().enumerate() {
            b2j.entry(ch).or_default().push(j);
        }

        // Порог autojunk из SequenceMatcher: при длине правой строки >= 200
        // символы с числом повторений (кроме первого) > 1% исключаются из b2j.
        if b.len() >= 200 {
            let ntest = b.len() / 100 + 1;
            b2j.retain(|_, idxs| idxs.len() <= ntest);
        }

        let lb = b.len();
        Self {
            a,
            b,
            b2j,
            prev_len: vec![0; lb],
            curr_len: vec![0; lb],
            prev_used: Vec::new(),
            curr_used: Vec::new(),
        }
    }

    fn find_longest_match(
        &mut self,
        alo: usize,
        ahi: usize,
        blo: usize,
        bhi: usize,
    ) -> (usize, usize, usize) {
        let mut best_i = alo;
        let mut best_j = blo;
        let mut best_size = 0;

        // Строгий порядок обхода (i, затем j) и строгое сравнение k > best_size
        // фиксируют приоритет самого раннего индекса слева, затем справа.
        for i in alo..ahi {
            if let Some(idxs) = self.b2j.get(&self.a[i]) {
                let start = idxs.partition_point(|&j| j < blo);
                for &j in &idxs[start..] {
                    if j >= bhi {
                        break;
                    }
                    let prev = if j > blo { self.prev_len[j - 1] } else { 0 };
                    let k = prev + 1;
                    self.curr_len[j] = k;
                    self.curr_used.push(j);
                    if k > best_size {
                        best_i = i + 1 - k;
                        best_j = j + 1 - k;
                        best_size = k;
                    }
                }
            }

            for &j in &self.prev_used {
                self.prev_len[j] = 0;
            }
            self.prev_used.clear();
            mem::swap(&mut self.prev_len, &mut self.curr_len);
            mem::swap(&mut self.prev_used, &mut self.curr_used);
        }

        for &j in &self.prev_used {
            self.prev_len[j] = 0;
        }
        self.prev_used.clear();

        // Расширение лучшего совпадения поверх популярных символов (в том числе
        // от начала окна (alo, blo), если непопулярных совпадений не нашлось).
        while best_i > alo && best_j > blo && self.a[best_i - 1] == self.b[best_j - 1] {
            best_i -= 1;
            best_j -= 1;
            best_size += 1;
        }
        while best_i + best_size < ahi
            && best_j + best_size < bhi
            && self.a[best_i + best_size] == self.b[best_j + best_size]
        {
            best_size += 1;
        }

        (best_i, best_j, best_size)
    }
}

pub(super) fn ratio(left: &str, right: &str) -> f64 {
    let a: Vec<char> = left.chars().collect();
    let b: Vec<char> = right.chars().collect();
    let total = a.len() + b.len();
    if total == 0 {
        return 1.0;
    }
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }

    let mut state = MatchState::new(&a, &b);
    let mut pending = vec![(0, a.len(), 0, b.len())];
    let mut matches = 0usize;

    while let Some((alo, ahi, blo, bhi)) = pending.pop() {
        let (i, j, k) = state.find_longest_match(alo, ahi, blo, bhi);
        if k > 0 {
            matches += k;
            if alo < i && blo < j {
                pending.push((alo, i, blo, j));
            }
            if i + k < ahi && j + k < bhi {
                pending.push((i + k, ahi, j + k, bhi));
            }
        }
    }

    (2.0 * matches as f64) / total as f64
}

#[cfg(test)]
mod tests {
    use super::ratio;

    fn assert_close(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-12,
            "expected {}, got {}",
            expected,
            actual
        );
    }

    #[test]
    fn empty_and_identical() {
        assert_eq!(ratio("", ""), 1.0);
        assert_eq!(ratio("", "alpha"), 0.0);
        assert_eq!(ratio("alpha", ""), 0.0);
        assert_eq!(ratio("alpha", "alpha"), 1.0);
    }

    #[test]
    fn unicode_code_points() {
        assert_close(ratio("привет мир", "привет риф"), 0.8);
        assert_close(ratio("a\u{0301}🎧", "a🎧"), 0.8);
        assert_close(ratio("音a楽", "音b楽"), 2.0 / 3.0);
    }

    #[test]
    fn asymmetry_from_tie_order() {
        let left = "ab1cd2e";
        let right = "cd3e4ab";
        assert_close(ratio(left, right), 2.0 / 7.0);
        assert_close(ratio(right, left), 3.0 / 7.0);
        assert!(ratio(left, right) < ratio(right, left));
    }

    #[test]
    fn earliest_right_tie_breaks_in_favor_of_first_occurrence() {
        assert_close(ratio("ab1z", "ab2z3ab"), 6.0 / 11.0);
    }

    #[test]
    fn asymmetry_and_threshold_for_autojunk() {
        let long = format!("x{}", "a".repeat(200));
        let short = format!("y{}", "a".repeat(198));
        assert_close(ratio(&long, &short), 396.0 / 400.0);
        assert_eq!(ratio(&short, &long), 0.0);

        let three_z = format!("{}zzz", "b".repeat(197));
        let four_z = format!("{}zzzz", "b".repeat(196));
        assert_close(ratio("z", &three_z), 2.0 / 201.0);
        assert_eq!(ratio("z", &four_z), 0.0);
    }

    #[test]
    fn extension_over_popular_chars() {
        let all_a = "a".repeat(200);
        assert_eq!(ratio(&all_a, &all_a), 1.0);

        let left_pref = format!("{}x", "a".repeat(200));
        let right_pref = format!("{}y", "a".repeat(200));
        assert_close(ratio(&left_pref, &right_pref), 400.0 / 402.0);

        let left_anchor = format!("x{}k{}", "a".repeat(50), "a".repeat(50));
        let right_anchor = format!("y{}k{}", "a".repeat(100), "a".repeat(100));
        assert_close(ratio(&left_anchor, &right_anchor), 202.0 / 304.0);
    }
}
