use std::collections::{HashMap, HashSet};

use crate::catalog::LikeStatus;
use crate::sc_likes::{self, LikedTrack};

/// O(1) lookup index combining hydrated liked IDs with live optimistic UI overrides.
#[derive(Clone, Debug, Default)]
pub struct LikedIndex {
    liked_ids: HashSet<String>,
    recovered_ids: HashSet<String>,
    overrides: HashMap<String, LikeStatus>,
    pending: HashMap<String, PendingRating>,
    rating_seq: u64,
    soundcloud_keys: HashSet<String>,
    soundcloud_count: usize,
    yandex_ids: HashSet<String>,
    revision: u64,
}

#[derive(Clone, Copy, Debug)]
struct PendingRating {
    seq: u64,
    button: LikeStatus,
    previous_override: Option<LikeStatus>,
}

impl LikedIndex {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    /// Replaces the base set of liked IDs from backend/store hydration.
    /// Existing live overrides are preserved until cleared or overwritten.
    pub fn hydrate_ids<I, S>(&mut self, ids: I)
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let next: HashSet<_> = ids.into_iter().map(Into::into)
            .filter(|id: &String| !id.is_empty() && !sc_likes::is_track_id(id)
                && !crate::yandex_collection::is_yandex_id(id)).collect();
        if self.liked_ids != next {
            self.liked_ids = next;
            self.bump_revision();
        }
    }

    pub fn hydrate_soundcloud(&mut self, tracks: &[LikedTrack]) {
        let mut keys = HashSet::new();
        for entry in tracks {
            keys.insert(entry.urn.clone());
            keys.insert(entry.row.track.id.clone());
            keys.extend(entry.aliases.iter().cloned());
        }
        if self.soundcloud_keys != keys || self.soundcloud_count != tracks.len() {
            self.soundcloud_keys = keys;
            self.soundcloud_count = tracks.len();
            self.bump_revision();
        }
    }

    pub(crate) fn hydrate_yandex(&mut self, tracks: &[crate::catalog::EntityTrack]) {
        if self.yandex_ids.len() == tracks.len() && tracks.iter().all(|row|
            crate::yandex_collection::track_id(&row.track.id).is_some_and(|id| self.yandex_ids.contains(id)))
        {
            return;
        }
        let next: HashSet<_> = tracks.iter().filter_map(|row| crate::yandex_collection::track_id(&row.track.id))
            .map(str::to_owned).collect();
        if self.yandex_ids != next {
            self.yandex_ids = next;
            self.bump_revision();
        }
    }

    pub fn hydrate_recovered_ids<'a>(&mut self, ids: impl IntoIterator<Item = &'a str>) {
        let next: HashSet<_> = ids.into_iter().filter(|id| !id.is_empty()
            && !sc_likes::is_track_id(id) && !id.starts_with("ya:") && !id.starts_with("yandex:"))
            .map(str::to_owned).collect();
        if self.recovered_ids != next {
            self.recovered_ids = next;
            self.bump_revision();
        }
    }

    fn contains_youtube(&self, id: &str) -> bool {
        self.liked_ids.contains(id) || self.recovered_ids.contains(id)
    }

    /// Applies an immediate optimistic rating override for a track ID.
    fn set_override(&mut self, id: impl Into<String>, status: LikeStatus) {
        let id = id.into();
        if !id.is_empty() && self.overrides.get(&id).copied() != Some(status) {
            self.overrides.insert(id, status);
            self.bump_revision();
        }
    }

    fn clear_override(&mut self, id: &str) {
        if self.overrides.remove(id).is_some() {
            self.bump_revision();
        }
    }

    pub fn begin_rating(&mut self, id: &str, status: LikeStatus) -> Option<u64> {
        if id.trim().is_empty() || self.pending.contains_key(id) {
            return None;
        }
        let button = match status {
            LikeStatus::Like | LikeStatus::Dislike => status,
            LikeStatus::Indifferent if self.status_of(id, None) == LikeStatus::Dislike => LikeStatus::Dislike,
            LikeStatus::Indifferent => LikeStatus::Like,
        };
        self.rating_seq = self.rating_seq.wrapping_add(1);
        let seq = self.rating_seq;
        let previous_override = self.overrides.get(id).copied();
        self.pending.insert(id.to_owned(), PendingRating { seq, button, previous_override });
        self.set_override(id, status);
        Some(seq)
    }

    pub fn pending_rating_button(&self, id: &str) -> Option<LikeStatus> {
        self.pending.get(id).map(|pending| pending.button)
    }

    pub fn has_pending_ratings(&self) -> bool {
        !self.pending.is_empty()
    }

    pub fn finish_rating(&mut self, id: &str, seq: u64, succeeded: bool) -> bool {
        let Some(pending) = self.pending.get(id).copied().filter(|pending| pending.seq == seq) else {
            return false;
        };
        self.pending.remove(id);
        if !succeeded {
            if let Some(previous) = pending.previous_override {
                self.set_override(id, previous);
            } else {
                self.clear_override(id);
            }
        }
        true
    }

    /// Resolves effective rating: live override -> hydrated liked set -> fallback -> `Indifferent`.
    pub fn status_of(&self, id: &str, fallback: Option<LikeStatus>) -> LikeStatus {
        if let Some(id) = crate::yandex_collection::track_id(id) {
            return if self.yandex_ids.contains(id) { LikeStatus::Like } else { LikeStatus::Indifferent };
        }
        if let Some(key) = sc_likes::track_urn(id).or_else(|| sc_likes::url_key(id)) {
            return if self.soundcloud_keys.contains(&key) { LikeStatus::Like } else { LikeStatus::Indifferent };
        }
        if let Some(&status) = self.overrides.get(id) {
            return status;
        }
        if self.contains_youtube(id) {
            return LikeStatus::Like;
        }
        fallback.unwrap_or(LikeStatus::Indifferent)
    }

    pub fn is_liked(&self, id: &str) -> bool {
        self.status_of(id, None) == LikeStatus::Like
    }

    /// Number of currently liked track IDs after applying live overrides.
    pub fn len(&self) -> usize {
        let base = self
            .liked_ids
            .union(&self.recovered_ids)
            .filter(|id| !matches!(self.overrides.get(id.as_str()), Some(LikeStatus::Dislike | LikeStatus::Indifferent)))
            .count();
        let added = self
            .overrides
            .iter()
            .filter(|(id, status)| **status == LikeStatus::Like && !self.contains_youtube(id.as_str()))
            .count();
        base + added + self.soundcloud_count + self.yandex_ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn clear(&mut self) {
        self.clear_youtube();
        self.hydrate_soundcloud(&[]);
        self.hydrate_yandex(&[]);
    }

    pub fn clear_youtube(&mut self) {
        let changed = !self.liked_ids.is_empty() || !self.recovered_ids.is_empty() || !self.overrides.is_empty();
        self.liked_ids.clear();
        self.recovered_ids.clear();
        self.overrides.clear();
        self.pending.clear();
        if changed {
            self.bump_revision();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hydrates_ids_and_resolves_fallback() {
        let mut idx = LikedIndex::new();
        assert!(idx.is_empty());
        idx.hydrate_ids(["t1", "t2", ""]);
        assert_eq!(idx.len(), 2);
        assert!(idx.is_liked("t1"));
        assert_eq!(idx.status_of("t1", Some(LikeStatus::Dislike)), LikeStatus::Like);
        assert!(!idx.is_liked("t3"));
        assert_eq!(idx.status_of("t3", Some(LikeStatus::Dislike)), LikeStatus::Dislike);
        assert_eq!(idx.status_of("t4", None), LikeStatus::Indifferent);
    }

    #[test]
    fn recovered_ids_are_session_only_and_do_not_override_local_mutations() {
        let mut index = LikedIndex::new();
        index.hydrate_ids(["imported", "overlap"]);
        index.hydrate_recovered_ids(["recovered", "overlap", "recovered"]);
        assert_eq!(index.len(), 3);
        let unlike = index.begin_rating("recovered", LikeStatus::Indifferent).unwrap();
        assert!(index.finish_rating("recovered", unlike, true));
        index.hydrate_recovered_ids(["recovered", "overlap"]);
        index.hydrate_ids(["imported", "overlap", "late-import"]);
        assert!(!index.is_liked("recovered"));
        assert!(index.is_liked("late-import"));
        assert_eq!(index.len(), 3);
        index.clear_youtube();
        assert!(index.is_empty());
    }

    #[test]
    fn applies_optimistic_overrides_and_updates_len() {
        let mut idx = LikedIndex::new();
        idx.hydrate_ids(["t1"]);
        assert_eq!(idx.len(), 1);

        idx.set_override("t1", LikeStatus::Indifferent);
        assert!(!idx.is_liked("t1"));
        assert_eq!(idx.status_of("t1", Some(LikeStatus::Like)), LikeStatus::Indifferent);
        assert_eq!(idx.len(), 0);

        idx.set_override("t2", LikeStatus::Like);
        assert!(idx.is_liked("t2"));
        assert_eq!(idx.len(), 1);

        idx.set_override("t2", LikeStatus::Dislike);
        assert_eq!(idx.status_of("t2", None), LikeStatus::Dislike);
        assert_eq!(idx.len(), 0);

        idx.clear_override("t1");
        assert!(idx.is_liked("t1"));
        assert_eq!(idx.len(), 1);
    }

    #[test]
    fn clear_removes_both_hydrated_and_override_state() {
        let mut idx = LikedIndex::new();
        idx.hydrate_ids(["t1", "t2"]);
        idx.set_override("t3", LikeStatus::Like);
        assert_eq!(idx.len(), 3);
        idx.clear();
        assert_eq!(idx.len(), 0);
        assert!(idx.is_empty());
        assert!(!idx.is_liked("t1"));
        assert!(!idx.is_liked("t3"));
    }

    #[test]
    fn pending_rating_blocks_only_repeated_actions_for_the_same_track() {
        let mut idx = LikedIndex::new();
        let first = idx.begin_rating("a", LikeStatus::Dislike).unwrap();
        assert_eq!(idx.pending_rating_button("a"), Some(LikeStatus::Dislike));
        assert!(idx.begin_rating("a", LikeStatus::Like).is_none());
        assert!(idx.begin_rating("b", LikeStatus::Like).is_some());
        assert!(idx.finish_rating("a", first, true));
        assert_eq!(idx.pending_rating_button("a"), None);
        assert_eq!(idx.status_of("a", None), LikeStatus::Dislike);
    }

    #[test]
    fn rejected_rating_restores_the_original_override_or_hydrated_state() {
        let mut idx = LikedIndex::new();
        idx.hydrate_ids(["liked"]);
        idx.set_override("disliked", LikeStatus::Dislike);
        for (id, button) in [("liked", LikeStatus::Like), ("disliked", LikeStatus::Dislike)] {
            let seq = idx.begin_rating(id, LikeStatus::Indifferent).unwrap();
            assert_eq!(idx.pending_rating_button(id), Some(button));
            assert_eq!(idx.status_of(id, None), LikeStatus::Indifferent);
            assert!(idx.finish_rating(id, seq, false));
            assert_eq!(idx.status_of(id, None), button);
        }
        idx.hydrate_ids(std::iter::empty::<&str>());
        assert!(!idx.is_liked("liked"));
    }

    #[test]
    fn stale_response_after_account_reset_does_not_finish_a_new_rating() {
        let mut idx = LikedIndex::new();
        let old = idx.begin_rating("a", LikeStatus::Like).unwrap();
        idx.clear();
        let current = idx.begin_rating("a", LikeStatus::Dislike).unwrap();
        assert!(!idx.finish_rating("a", old, false));
        assert_eq!(idx.pending_rating_button("a"), Some(LikeStatus::Dislike));
        assert!(idx.finish_rating("a", current, true));
        assert_eq!(idx.status_of("a", None), LikeStatus::Dislike);
    }
}
