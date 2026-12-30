use super::{read_legacy_cache, LikedTrack};
use crate::catalog::{EntityTrack, EntityTrackData, Track};
use crate::library_db::{err, open};
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction, TransactionBehavior};
use std::io;
use std::path::Path;

pub(super) struct Stored {
    pub remote: Option<Vec<LikedTrack>>,
    pub local: Vec<(LikedTrack, bool)>,
    pub count: Option<usize>,
}

fn connect(root: &Path) -> io::Result<Connection> {
    let db = open(root)?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS sc_accounts (
           account TEXT PRIMARY KEY, remote_present INTEGER NOT NULL, virtual_count INTEGER
         );
         CREATE TABLE IF NOT EXISTS sc_likes (
           account TEXT NOT NULL, local INTEGER NOT NULL, position INTEGER NOT NULL,
           urn TEXT NOT NULL, track_id TEXT NOT NULL, title TEXT NOT NULL, artist TEXT NOT NULL,
           track_album TEXT, artwork TEXT, track_duration TEXT, liked_at_ms INTEGER,
           unavailable INTEGER NOT NULL, artists TEXT NOT NULL, artist_ids TEXT NOT NULL,
           album TEXT, album_id TEXT, playlist_id TEXT, audio_playlist_id TEXT, duration TEXT, views TEXT,
           is_popular INTEGER NOT NULL, like_status TEXT, is_available INTEGER,
           PRIMARY KEY (account, local, position)
         );
         CREATE TABLE IF NOT EXISTS sc_like_aliases (
           account TEXT NOT NULL, local INTEGER NOT NULL, track_position INTEGER NOT NULL,
           position INTEGER NOT NULL, alias TEXT NOT NULL,
           PRIMARY KEY (account, local, track_position, position)
         );",
    ).map_err(err)?;
    Ok(db)
}

fn account(db: &Connection, account: &str) -> io::Result<Option<(bool, Option<usize>)>> {
    db.query_row(
        "SELECT remote_present, virtual_count FROM sc_accounts WHERE account=?1",
        [account],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .optional()
    .map_err(err)
}

fn migrate_account(tx: &Transaction<'_>, path: &Path, id: &str) -> io::Result<()> {
    if account(tx, id)?.is_some() {
        return Ok(());
    }
    let Some(data) = read_legacy_cache(path, id)? else {
        return Ok(());
    };
    tx.execute(
        "INSERT INTO sc_accounts VALUES (?1, ?2, ?3)",
        params![id, data.remote.is_some(), data.count],
    )
    .map_err(err)?;
    if let Some(remote) = &data.remote {
        replace_rows(tx, id, false, remote.iter().map(|row| (row, false)))?;
    }
    replace_rows(
        tx,
        id,
        true,
        data.local
            .iter()
            .map(|(row, unavailable)| (row, *unavailable)),
    )
}

pub(super) fn migrate(root: &Path, path: &Path, id: &str) -> io::Result<()> {
    let mut db = connect(root)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(err)?;
    migrate_account(&tx, path, id)?;
    tx.commit().map_err(err)
}

pub(super) fn read(root: &Path, path: &Path, id: &str) -> io::Result<Stored> {
    let mut db = connect(root)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(err)?;
    migrate_account(&tx, path, id)?;
    let (remote_present, count) = account(&tx, id)?.unwrap_or_default();
    let remote = if remote_present {
        Some(
            read_rows(&tx, id, false)?
                .into_iter()
                .map(|(row, _)| row)
                .collect(),
        )
    } else {
        None
    };
    let local = read_rows(&tx, id, true)?;
    tx.commit().map_err(err)?;
    Ok(Stored {
        remote,
        local,
        count,
    })
}

pub(super) fn write(
    root: &Path,
    path: &Path,
    id: &str,
    remote: Option<(&[LikedTrack], Option<usize>)>,
    local: Option<&[(&LikedTrack, bool)]>,
) -> io::Result<()> {
    let mut db = connect(root)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(err)?;
    migrate_account(&tx, path, id)?;
    tx.execute(
        "INSERT OR IGNORE INTO sc_accounts VALUES (?1, 0, NULL)",
        [id],
    )
    .map_err(err)?;
    if let Some((tracks, count)) = remote {
        replace_rows(&tx, id, false, tracks.iter().map(|row| (row, false)))?;
        tx.execute(
            "UPDATE sc_accounts SET remote_present=1, virtual_count=?2 WHERE account=?1",
            params![id, count],
        )
        .map_err(err)?;
    }
    if let Some(local) = local {
        replace_rows(&tx, id, true, local.iter().copied())?;
    }
    tx.commit().map_err(err)
}

fn replace_rows<'a>(
    tx: &Transaction<'_>,
    id: &str,
    local: bool,
    rows: impl IntoIterator<Item = (&'a LikedTrack, bool)>,
) -> io::Result<()> {
    tx.execute(
        "DELETE FROM sc_like_aliases WHERE account=?1 AND local=?2",
        params![id, local],
    )
    .map_err(err)?;
    tx.execute(
        "DELETE FROM sc_likes WHERE account=?1 AND local=?2",
        params![id, local],
    )
    .map_err(err)?;
    let mut insert_track = tx
        .prepare(
            "INSERT INTO sc_likes VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11,
         ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23)",
        )
        .map_err(err)?;
    let mut insert_alias = tx
        .prepare("INSERT INTO sc_like_aliases VALUES (?1, ?2, ?3, ?4, ?5)")
        .map_err(err)?;
    for (position, (liked, unavailable)) in rows.into_iter().enumerate() {
        let row = &liked.row;
        let track = &row.track;
        let artwork = track.artwork.as_deref().and_then(super::cache_artwork);
        insert_track
            .execute(params![
                id,
                local,
                position,
                liked.urn,
                track.id,
                track.title,
                track.artist,
                track.album,
                artwork,
                track.duration,
                liked.liked_at_ms,
                unavailable,
                serde_json::to_string(&row.artists).map_err(err)?,
                serde_json::to_string(&row.artist_ids).map_err(err)?,
                row.album,
                row.album_id,
                row.playlist_id,
                row.audio_playlist_id,
                row.duration,
                row.views,
                row.is_popular,
                row.like_status,
                row.is_available,
            ])
            .map_err(err)?;
        for (alias_position, alias) in liked.aliases.iter().enumerate() {
            insert_alias
                .execute(params![id, local, position, alias_position, alias])
                .map_err(err)?;
        }
    }
    Ok(())
}

fn read_rows(tx: &Transaction<'_>, id: &str, local: bool) -> io::Result<Vec<(LikedTrack, bool)>> {
    let mut statement = tx.prepare(
        "SELECT urn, track_id, title, artist, track_album, artwork, track_duration, liked_at_ms,
         unavailable, artists, artist_ids, album, album_id, playlist_id, audio_playlist_id,
         duration, views, is_popular, like_status, is_available
         FROM sc_likes WHERE account=?1 AND local=?2 ORDER BY position"
    ).map_err(err)?;
    let mut rows = statement
        .query_map(params![id, local], read_track)
        .map_err(err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(err)?;
    let mut statement = tx
        .prepare(
            "SELECT track_position, alias FROM sc_like_aliases WHERE account=?1 AND local=?2
         ORDER BY track_position, position",
        )
        .map_err(err)?;
    let aliases = statement
        .query_map(params![id, local], |row| {
            Ok((row.get::<_, usize>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(err)?;
    for alias in aliases {
        let (position, alias) = alias.map_err(err)?;
        let (track, _) = rows
            .get_mut(position)
            .ok_or_else(|| err("Invalid SoundCloud alias position"))?;
        track.aliases.push(alias);
    }
    Ok(rows)
}

fn read_track(row: &Row<'_>) -> rusqlite::Result<(LikedTrack, bool)> {
    let mut track = Track::from_saved_catalog(row.get(1)?, row.get(2)?, row.get(3)?);
    track.album = row.get(4)?;
    track.artwork = row.get(5)?;
    track.duration = row.get(6)?;
    let decode = |index| {
        serde_json::from_str::<Vec<Option<String>>>(&row.get::<_, String>(index)?).map_err(
            |error| {
                rusqlite::Error::FromSqlConversionFailure(
                    index,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            },
        )
    };
    let liked = LikedTrack {
        urn: row.get(0)?,
        liked_at_ms: row.get(7)?,
        aliases: Vec::new(),
        row: EntityTrack::new(EntityTrackData {
            track,
            artists: decode(9)?,
            artist_ids: decode(10)?,
            album: row.get(11)?,
            album_id: row.get(12)?,
            playlist_id: row.get(13)?,
            audio_playlist_id: row.get(14)?,
            duration: row.get(15)?,
            views: row.get(16)?,
            is_popular: row.get(17)?,
            like_status: row.get(18)?,
            is_available: row.get(19)?,
        }),
    };
    Ok((liked, row.get(8)?))
}
