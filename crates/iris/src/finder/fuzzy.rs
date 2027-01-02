//! The matcher Search Everywhere ranks with: the letters of the query in
//! order, anywhere in a name, scored the way an IDE's "Go to" scores them.
//!
//! A letter matched at the start of a word (after `/`, `_`, `-`, `.` or a
//! space, or a capital after a small letter, the hump of `camelCase`) counts
//! more than one in the middle of a word, a run of matched letters counts
//! more than the same letters apart, and skipped letters cost a little. So
//! `pl` finds `ProductList` before `Spline`, and `prodl` finds it too.
//!
//! The best placement of the query's letters is found by dynamic
//! programming over the query and the name, in the matcher's own buffers:
//! after the first few names a search allocates nothing per name.

/// What a matched letter is worth before its bonuses.
const MATCH: i32 = 16;
/// A letter that starts the name.
const BONUS_FIRST: i32 = 10;
/// A letter that starts a word inside the name.
const BONUS_WORD: i32 = 8;
/// A capital after a small letter.
const BONUS_HUMP: i32 = 7;
/// A letter right after the previous matched one.
const BONUS_RUN: i32 = 6;
/// A letter written in the query's case.
const BONUS_CASE: i32 = 1;
/// Skipping letters between two matched ones: once, then per letter.
const GAP_OPEN: i32 = 3;
const GAP_EXTEND: i32 = 1;
/// Letters before the first match, each, up to `LEAD_MAX` of them.
const LEAD: i32 = 1;
const LEAD_MAX: i32 = 12;
/// The whole name is the query, or starts with it.
const BONUS_EXACT: i32 = 60;
const BONUS_PREFIX: i32 = 30;

/// Longer names are scored on their first this many letters: a name is a
/// line of a list, and nothing past this is seen.
const MAX_NAME: usize = 256;
/// Longer queries are cut here.
const MAX_QUERY: usize = 64;

/// No placement: a value lower than any score.
const NONE: i32 = i32::MIN / 4;

/// A matcher for one query, reused for every name it is tried on.
#[derive(Debug, Default)]
pub struct Matcher {
    /// The query's letters, and the same in lower case.
    query: Vec<char>,
    folded: Vec<char>,
    /// The name being scored, its letters folded, and each one's bonus.
    name: Vec<char>,
    name_folded: Vec<char>,
    bonus: Vec<i32>,
    /// `best[i * n + j]`: the best score of the query's first `i + 1`
    /// letters with letter `i` matched at `j`; `from` the letter before's
    /// place.
    best: Vec<i32>,
    from: Vec<u16>,
}

impl Matcher {
    /// A matcher for `query`. An empty query matches every name with a
    /// score of 0.
    #[must_use]
    pub fn new(query: &str) -> Self {
        let query: Vec<char> = query
            .chars()
            .filter(|c| !c.is_whitespace())
            .take(MAX_QUERY)
            .collect();
        let folded = query.iter().map(|c| fold(*c)).collect();
        Self {
            query,
            folded,
            ..Self::default()
        }
    }

    /// Whether the query is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.query.is_empty()
    }

    /// The score of `name`, or `None` when the query's letters are not all
    /// in it in order. When `places` is given, it is filled with the index
    /// (in characters) of each matched letter.
    pub fn score(&mut self, name: &str, places: Option<&mut Vec<usize>>) -> Option<i32> {
        if self.query.is_empty() {
            if let Some(places) = places {
                places.clear();
            }
            return Some(0);
        }
        self.name.clear();
        self.name.extend(name.chars().take(MAX_NAME));
        self.name_folded.clear();
        self.name_folded.extend(self.name.iter().map(|c| fold(*c)));
        if !self.is_subsequence() {
            return None;
        }
        self.fill_bonus();
        let (score, last) = self.place()?;
        if let Some(places) = places {
            self.trace(last, places);
        }
        Some(score + self.whole_bonus())
    }

    /// A quick refusal before the full score.
    fn is_subsequence(&self) -> bool {
        let mut letters = self.name_folded.iter();
        self.folded.iter().all(|q| letters.any(|c| c == q))
    }

    fn fill_bonus(&mut self) {
        self.bonus.clear();
        let mut previous: Option<char> = None;
        for &c in &self.name {
            let bonus = match previous {
                None => BONUS_FIRST,
                Some(p) if is_separator(p) && !is_separator(c) => BONUS_WORD,
                Some(p) if p.is_lowercase() && c.is_uppercase() => BONUS_HUMP,
                Some(p) if p.is_alphabetic() && c.is_numeric() => BONUS_HUMP / 2,
                Some(_) => 0,
            };
            self.bonus.push(bonus);
            previous = Some(c);
        }
    }

    /// Fills the table, and answers the best score and where its last
    /// letter is.
    fn place(&mut self) -> Option<(i32, usize)> {
        let m = self.query.len();
        let n = self.name.len();
        self.best.clear();
        self.best.resize(m * n, NONE);
        self.from.clear();
        self.from.resize(m * n, 0);
        for i in 0..m {
            // The best of the row above up to two places back, less the gap
            // to here: `carry` is that best with the gap already taken off.
            let mut carry = NONE;
            let mut carry_at = 0_u16;
            for j in i..n {
                if i > 0 && j >= 2 {
                    let above = self.best[(i - 1) * n + j - 2];
                    carry = (carry - GAP_EXTEND).max(NONE);
                    if above > NONE && above - GAP_OPEN > carry {
                        carry = above - GAP_OPEN;
                        carry_at = index(j - 2);
                    }
                }
                if self.name_folded[j] != self.folded[i] {
                    continue;
                }
                let own = MATCH
                    + self.bonus[j]
                    + if self.name[j] == self.query[i] {
                        BONUS_CASE
                    } else {
                        0
                    };
                let (score, from) = if i == 0 {
                    (
                        -i32::try_from(j).unwrap_or(LEAD_MAX).min(LEAD_MAX) * LEAD,
                        0,
                    )
                } else {
                    let run = if j >= 1 {
                        let before = self.best[(i - 1) * n + j - 1];
                        if before > NONE {
                            before + BONUS_RUN
                        } else {
                            NONE
                        }
                    } else {
                        NONE
                    };
                    if run >= carry {
                        (run, index(j.saturating_sub(1)))
                    } else {
                        (carry, carry_at)
                    }
                };
                if score <= NONE {
                    continue;
                }
                self.best[i * n + j] = score + own;
                self.from[i * n + j] = from;
            }
        }
        let row = (m - 1) * n;
        (0..n)
            .filter(|j| self.best[row + j] > NONE)
            .max_by_key(|j| (self.best[row + j], std::cmp::Reverse(*j)))
            .map(|j| (self.best[row + j], j))
    }

    /// The places of the matched letters, from the last one's.
    fn trace(&self, last: usize, places: &mut Vec<usize>) {
        let n = self.name.len();
        places.clear();
        let mut j = last;
        for i in (0..self.query.len()).rev() {
            places.push(j);
            j = usize::from(self.from[i * n + j]);
        }
        places.reverse();
    }

    fn whole_bonus(&self) -> i32 {
        if self.name_folded == self.folded {
            BONUS_EXACT
        } else if self.name_folded.starts_with(&self.folded) {
            BONUS_PREFIX
        } else {
            0
        }
    }
}

/// A place as the table keeps it: names are cut at [`MAX_NAME`], so it fits.
fn index(j: usize) -> u16 {
    u16::try_from(j).unwrap_or(u16::MAX)
}

fn fold(c: char) -> char {
    crate::words::fold_char(c)
}

fn is_separator(c: char) -> bool {
    matches!(c, '/' | '\\' | '_' | '-' | '.' | ' ' | ':' | ',')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn score(query: &str, name: &str) -> Option<i32> {
        Matcher::new(query).score(name, None)
    }

    fn places(query: &str, name: &str) -> Vec<usize> {
        let mut out = Vec::new();
        Matcher::new(query).score(name, Some(&mut out)).unwrap();
        out
    }

    #[test]
    fn the_letters_must_all_be_there_in_order() {
        assert!(score("pl", "ProductList").is_some());
        assert!(score("lp", "ProductList").is_none());
        assert!(score("px", "ProductList").is_none());
        assert_eq!(score("", "anything"), Some(0));
    }

    #[test]
    fn word_starts_and_humps_rank_first() {
        assert!(score("pl", "ProductList") > score("pl", "Spline"));
        assert!(score("pl", "src/product_list.byd") > score("pl", "src/sample.byd"));
        assert!(score("tile", "Tile") > score("tile", "TileGrid"));
        assert!(score("tile", "TileGrid") > score("tile", "ProductTile"));
        assert!(score("main", "main.byd") > score("main", "domain.byd"));
    }

    #[test]
    fn a_run_counts_more_than_the_same_letters_apart() {
        assert!(score("prod", "ProductList") > score("prod", "PreviewRoleDock"));
    }

    #[test]
    fn the_places_are_where_the_letters_were_matched_best() {
        assert_eq!(places("pl", "ProductList"), vec![0, 7]);
        assert_eq!(places("prodl", "ProductList"), vec![0, 1, 2, 3, 7]);
        assert_eq!(places("mb", "src/main.byd"), vec![4, 9]);
        // The later word start beats the earlier letter in the middle.
        assert_eq!(places("li", "olive Line"), vec![6, 7]);
    }

    #[test]
    fn case_and_spaces_in_the_query_do_not_matter() {
        assert_eq!(
            score("product list", "ProductList"),
            score("productlist", "ProductList")
        );
        assert!(score("PRODUCTLIST", "ProductList").is_some());
        assert!(score("Product", "ProductList") > score("product", "ProductList"));
    }

    #[test]
    fn spanish_diacritics_match_unaccented_queries() {
        for (query, name) in [
            ("tamano", "tamaño"),
            ("linea", "línea"),
            ("arbol", "árbol"),
            ("codigo", "código"),
            ("busqueda", "búsqueda"),
        ] {
            assert!(score(query, name).is_some(), "{query} should match {name}");
        }
    }

    #[test]
    fn a_long_name_is_scored_on_its_start() {
        let long = format!("{}needle", "x".repeat(400));
        assert!(score("needle", &long).is_none());
        let near = format!("{}needle", "x".repeat(100));
        assert!(score("needle", &near).is_some());
    }
}
