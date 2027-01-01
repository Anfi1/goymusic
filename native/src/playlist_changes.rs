use crate::catalog::{HomeItem, Playlist};

#[derive(Clone)]
pub(crate) enum Change {
    Create(String, String),
    Rename(String, String),
    Delete(String),
}

impl Change {
    pub fn sidebar(&self, rows: &mut Vec<Playlist>) {
        match self {
            Self::Create(id, title) if !rows.iter().any(|row| row.id == *id) => {
                rows.insert(
                    0,
                    Playlist {
                        id: id.clone(),
                        title: title.clone(),
                        owned: true,
                        can_add: true,
                        author: None,
                        artwork: None,
                        thumb_url: None,
                        count: None,
                    },
                );
            }
            Self::Rename(id, title) => {
                for row in rows.iter_mut().filter(|row| row.id == *id) {
                    row.title.clone_from(title);
                }
            }
            Self::Delete(id) => rows.retain(|row| row.id != *id),
            _ => {}
        }
    }

    pub fn library(&self, rows: &mut Vec<HomeItem>) {
        let matches = |row: &HomeItem, id: &str| {
            row.item_type == "playlist" && (row.id == id || row.playlist_id.as_deref() == Some(id))
        };
        match self {
            Self::Create(id, title) if !rows.iter().any(|row| matches(row, id)) => {
                rows.insert(
                    0,
                    HomeItem {
                        id: id.clone(),
                        item_type: "playlist".into(),
                        title: title.clone(),
                        playlist_id: Some(id.clone()),
                        display_type: None,
                        artists: Vec::new(),
                        artist_ids: Vec::new(),
                        thumb_url: None,
                        album_id: None,
                        year: None,
                        description: None,
                        is_pinned: false,
                        duration: None,
                        views: None,
                        source: None,
                    },
                );
            }
            Self::Rename(id, title) => {
                for row in rows.iter_mut().filter(|row| matches(row, id)) {
                    row.title.clone_from(title);
                }
            }
            Self::Delete(id) => rows.retain(|row| !matches(row, id)),
            _ => {}
        }
    }
}

// Изменения храним только пока в пути более ранний снимок списка.
#[derive(Default)]
pub(crate) struct Pending {
    pub sidebar: Option<Vec<Change>>,
    pub library: Vec<Change>,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replay_keeps_order_metadata_and_does_not_restore_removed_rows() {
        let mut sidebar = vec![];
        let mut cards = vec![];
        let first = Change::Create("PL1".into(), "Old".into());
        first.sidebar(&mut sidebar);
        first.library(&mut cards);
        cards[0].description = Some("10 songs".into());
        sidebar[0].count = Some("10".into());
        for change in [
            first,
            Change::Create("PL2".into(), "Gone".into()),
            Change::Rename("PL1".into(), "New".into()),
            Change::Delete("PL2".into()),
            Change::Rename("PL2".into(), "Late".into()),
        ] {
            change.sidebar(&mut sidebar);
            change.library(&mut cards);
        }
        assert_eq!((sidebar.len(), cards.len()), (1, 1));
        assert_eq!(sidebar[0].title, "New");
        assert_eq!(cards[0].title, "New");
        assert_eq!(sidebar[0].count.as_deref(), Some("10"));
        assert_eq!(cards[0].description.as_deref(), Some("10 songs"));
    }
}
