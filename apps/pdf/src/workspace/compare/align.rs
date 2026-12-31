use std::{
    cmp::Reverse,
    collections::{HashMap, VecDeque, hash_map::Entry},
    hash::{DefaultHasher, Hash, Hasher},
};

use gpui_kit::SharedString;

use super::{Cancellation, model::PagePair, source::Page};

pub(super) struct AlignedRow {
    pub pages: PagePair,
    pub moved: bool,
}

/// Pair exact matches (including relocated pages), then match changed pages by
/// adjacent words distinctive to a single page in each version. Pair any
/// remaining pages in balanced gaps between ordered content anchors.
pub(super) fn align(
    pages: [&[Page]; 2],
    cancel: &Cancellation,
) -> Result<Vec<AlignedRow>, SharedString> {
    let [old, new] = pages;
    let mut exact: HashMap<u64, VecDeque<usize>> = HashMap::new();
    for (page, source) in old.iter().enumerate() {
        exact.entry(source.fingerprint).or_default().push_back(page);
    }
    let mut matching: Vec<_> = new
        .iter()
        .map(|source| {
            exact
                .get_mut(&source.fingerprint)
                .and_then(VecDeque::pop_front)
        })
        .collect();
    let mut taken = vec![false; old.len()];
    for &page in matching.iter().flatten() {
        taken[page] = true;
    }

    let left = signatures(old, cancel)?;
    let right = signatures(new, cancel)?;
    let mut scores = HashMap::<_, usize>::new();
    for (hash, old_page) in left {
        cancel.check()?;
        if let (Some(a), Some(&Some(b))) = (old_page, right.get(&hash))
            && !taken[a]
            && matching[b].is_none()
        {
            *scores.entry((a, b)).or_default() += 1;
        }
    }
    let mut candidates: Vec<_> = scores.into_iter().collect();
    candidates.sort_unstable_by_key(|&((a, b), score)| (Reverse(score), a.abs_diff(b), a, b));
    for ((a, b), _) in candidates {
        if !taken[a] && matching[b].is_none() {
            taken[a] = true;
            matching[b] = Some(a);
        }
    }

    let anchors = ordered_pairs(&matching);
    let moved: Vec<_> = matching.iter().map(Option::is_some).collect();
    let mut rows = Vec::with_capacity(old.len().max(new.len()));
    let (mut a_start, mut b_start) = (0, 0);
    for (a, b) in anchors.into_iter().chain([(old.len(), new.len())]) {
        cancel.check()?;
        let mut removed: Vec<_> = (a_start..a).filter(|&a| !taken[a]).collect();
        let added: Vec<_> = (b_start..b).filter(|&b| matching[b].is_none()).collect();
        // A balanced gap may contain a completely rewritten page or a
        // picture that has no anchor. Keep those pages side by side.
        if removed.len() == added.len() {
            for (a, b) in removed.drain(..).zip(added) {
                matching[b] = Some(a);
            }
        }
        for page in b_start..b {
            rows.push(AlignedRow {
                pages: [matching[page], Some(page)],
                moved: moved[page],
            });
        }
        for page in removed {
            rows.push(AlignedRow {
                pages: [Some(page), None],
                moved: false,
            });
        }
        if b < new.len() {
            rows.push(AlignedRow {
                pages: [Some(a), Some(b)],
                moved: false,
            });
        }
        (a_start, b_start) = (a + 1, b + 1);
    }
    Ok(rows)
}

fn signatures(
    pages: &[Page],
    cancel: &Cancellation,
) -> Result<HashMap<u64, Option<usize>>, SharedString> {
    let mut unique = HashMap::new();
    for (page, source) in pages.iter().enumerate() {
        cancel.check()?;
        for words in source.words.windows(2) {
            let mut hash = DefaultHasher::new();
            words[0].text.hash(&mut hash);
            words[1].text.hash(&mut hash);
            match unique.entry(hash.finish()) {
                Entry::Vacant(slot) => {
                    slot.insert(Some(page));
                }
                Entry::Occupied(mut slot) if *slot.get() != Some(page) => {
                    slot.insert(None);
                }
                Entry::Occupied(_) => {}
            }
        }
    }
    Ok(unique)
}

/// The longest sequence of matched pages in order in both versions. Pairs
/// outside it are moves. A page-number shift alone never counts as a move.
fn ordered_pairs(matching: &[Option<usize>]) -> Vec<(usize, usize)> {
    let mut tails: Vec<(usize, usize)> = Vec::new();
    let mut previous = vec![None; matching.len()];
    for (b, &a) in matching.iter().enumerate() {
        let Some(a) = a else { continue };
        let index = tails.partition_point(|&(old, _)| old < a);
        previous[b] = index.checked_sub(1).map(|i| tails[i]);
        if index == tails.len() {
            tails.push((a, b));
        } else {
            tails[index] = (a, b);
        }
    }
    let mut pairs = Vec::with_capacity(tails.len());
    let mut pair = tails.last().copied();
    while let Some((a, b)) = pair {
        pairs.push((a, b));
        pair = previous[b];
    }
    pairs.reverse();
    pairs
}
