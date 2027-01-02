//! The automatic playlists, each combining the streaming shelf with the
//! local one: favorites, most played, recently added and available offline.
//! They are derived data, computed on demand from the library, the history
//! and the play database, never stored as playlists of their own.

use std::collections::{HashMap, HashSet};

use gpui::App;
use music::{ItemId, Playlist, Track, TrackId};
use rusqlite::Connection;

use crate::{History, Library, Shelf, Sonora};

/// The liked songs, streaming and local together.
pub const SMART_FAVORITES: &str = "smart:favorites";
/// The most played songs, streaming and local together.
pub const SMART_MOST_PLAYED: &str = "smart:most-played";
/// The newest songs in the library, streaming and local together.
pub const SMART_RECENTLY_ADDED: &str = "smart:recently-added";
/// The online songs that play with no network: the ones downloaded on purpose
/// and the ones the played-track cache still holds.
pub const SMART_OFFLINE: &str = "smart:offline";

/// The smart ids, in the order the Playlists page lists them.
const SMART_IDS: [&str; 4] = [
    SMART_FAVORITES,
    SMART_MOST_PLAYED,
    SMART_RECENTLY_ADDED,
    SMART_OFFLINE,
];

/// Whether `id` names one of the automatic playlists rather than a stored one.
pub fn is_smart(id: &str) -> bool {
    id.starts_with("smart:")
}

/// The synthetic playlist for one smart id, or `None` for an unknown id.
pub fn smart_playlist(id: &str, cx: &App) -> Option<Playlist> {
    if !SMART_IDS.contains(&id) {
        return None;
    }
    let tracks = smart_tracks(id, cx);
    Some(Playlist {
        id: ItemId::provider(id),
        name: title(id),
        owner: String::new(),
        owner_id: String::new(),
        owned: false,
        cover: tracks
            .first()
            .and_then(|track| track.cover.as_deref().map(str::to_owned)),
        track_count: tracks.len() as u32,
        modified_at: None,
        ..Default::default()
    })
}

/// All the automatic playlists, favorites first.
pub fn smart_playlists(cx: &App) -> Vec<Playlist> {
    SMART_IDS
        .iter()
        .filter_map(|id| smart_playlist(id, cx))
        .collect()
}

/// The tracks of one smart id, or an empty list for an unknown id.
pub fn smart_tracks(id: &str, cx: &App) -> Vec<Track> {
    let Some(sonora) = cx.try_global::<Sonora>() else {
        return Vec::new();
    };
    if id == SMART_OFFLINE {
        return offline(sonora, cx);
    }
    let library = sonora.library.read(cx);
    let history = sonora.history.read(cx);
    match id {
        SMART_FAVORITES => favorites(library),
        SMART_MOST_PLAYED => most_played(library, history),
        SMART_RECENTLY_ADDED => recently_added(library),
        _ => Vec::new(),
    }
}

/// The localized title of a smart id. Unknown ids are named as-is.
fn title(id: &str) -> String {
    let key = match id {
        SMART_FAVORITES => "smart-favorites",
        SMART_MOST_PLAYED => "smart-most-played",
        SMART_RECENTLY_ADDED => "smart-recently-added",
        SMART_OFFLINE => "smart-offline-available",
        _ => return id.to_string(),
    };
    i18n::lookup(key, None).to_string()
}

/// Every track the library and history can resolve, by id. History comes
/// first, then the shelves, so a library track wins over the history's copy
/// of the same song.
fn track_map(library: &Library, history: &History) -> HashMap<TrackId, Track> {
    let mut map = HashMap::new();
    for track in history
        .tracks()
        .iter()
        .chain(library.state(Shelf::Streaming).tracks())
        .chain(library.state(Shelf::Local).tracks())
    {
        if let Some(id) = &track.id {
            map.insert(id.clone(), track.clone());
        }
    }
    map
}

/// Favorites from both shelves, newest first, with no cap.
fn favorites(library: &Library) -> Vec<Track> {
    let mut tracks: Vec<Track> = [Shelf::Streaming, Shelf::Local]
        .into_iter()
        .flat_map(|shelf| library.favorite_tracks(shelf).iter().cloned())
        .collect();
    dedupe(&mut tracks);
    sort_by_added_desc(&mut tracks);
    tracks
}

/// The 200 most played songs, by the play counts kept in the database.
fn most_played(library: &Library, history: &History) -> Vec<Track> {
    let map = track_map(library, history);
    most_played_ids()
        .into_iter()
        .filter_map(|id| map.get(&TrackId::from(id.as_str())).cloned())
        .collect()
}

/// The 200 newest songs in the library. On a Saved streaming shelf the tracks
/// are the favorites, so this degrades to the recently liked there.
fn recently_added(library: &Library) -> Vec<Track> {
    let mut tracks: Vec<Track> = [Shelf::Streaming, Shelf::Local]
        .into_iter()
        .flat_map(|shelf| library.state(shelf).tracks().iter().cloned())
        .collect();
    dedupe(&mut tracks);
    sort_by_added_desc(&mut tracks);
    tracks.truncate(200);
    tracks
}

/// Drops every track after the first with its id. Tracks with no id are kept.
fn dedupe(tracks: &mut Vec<Track>) {
    let mut seen = HashSet::new();
    tracks.retain(|track| match &track.id {
        Some(id) => seen.insert(id.clone()),
        None => true,
    });
}

/// Newest `added_at` first, with tracks that have none last.
fn sort_by_added_desc(tracks: &mut [Track]) {
    tracks.sort_by_key(|a| std::cmp::Reverse(a.added_at));
}

/// The ids of the 200 most played tracks, seeding the counts from `plays` first.
fn most_played_ids() -> Vec<String> {
    let Ok(connection) = storage::Database::standard().open() else {
        log::warn!("smart playlists: cannot open the play database");
        return Vec::new();
    };
    seed_play_counts(&connection);
    query_ids(
        &connection,
        "SELECT track_id FROM play_counts ORDER BY count DESC, last_played_at DESC LIMIT 200",
    )
}

/// Seeds `play_counts` from the surviving plays, creating the table first as a
/// guard (it also lives in the storage schema). Only rows that are missing are
/// added: a row that already exists keeps its count, which the per-play upsert
/// in history keeps going, so pruning the plays log can never lower a count.
fn seed_play_counts(connection: &Connection) {
    if let Err(error) = connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS play_counts (
            scope TEXT NOT NULL,
            provider TEXT NOT NULL,
            track_id TEXT NOT NULL,
            count INTEGER NOT NULL,
            last_played_at INTEGER NOT NULL,
            PRIMARY KEY (scope, provider, track_id)
        );",
    ) {
        log::warn!("smart playlists: cannot create play_counts: {error}");
        return;
    }
    if let Err(error) = connection.execute(
        "INSERT OR IGNORE INTO play_counts (scope, provider, track_id, count, last_played_at)
         SELECT scope, provider, track_id, COUNT(*), MAX(played_at) FROM plays
         GROUP BY scope, provider, track_id",
        [],
    ) {
        log::warn!("smart playlists: cannot seed play counts: {error}");
    }
}

/// The first column of every row a query answers, or an empty list on failure.
fn query_ids(connection: &Connection, sql: &str) -> Vec<String> {
    let mut statement = match connection.prepare(sql) {
        Ok(statement) => statement,
        Err(error) => {
            log::warn!("smart playlists: cannot prepare {sql}: {error}");
            return Vec::new();
        }
    };
    match statement.query_map([], |row| row.get::<_, String>(0)) {
        Ok(rows) => rows.filter_map(|row| row.ok()).collect(),
        Err(error) => {
            log::warn!("smart playlists: cannot read {sql}: {error}");
            Vec::new()
        }
    }
}

/// One row of the offline list as it is kept: the track itself, whether the
/// listener downloaded it on purpose, and when it was last downloaded or played.
struct OfflineRow {
    track: Track,
    manual: bool,
    seen_at: i64,
}

/// The online songs that play with no network. A song downloaded on purpose is
/// in once its download has landed; a song that only played is in while the
/// played-track cache still holds it, which the vault answers for. Downloads
/// come first, newest first in each half. The download mark in the track list
/// already only ever shows for a manual download, so cached songs carry no
/// mark here either.
fn offline(sonora: &Sonora, cx: &App) -> Vec<Track> {
    let Some(provider) = sonora.session.read(cx).provider_slug() else {
        return Vec::new();
    };
    let downloads = sonora.downloads.read(cx);
    let shelf = sonora.playback.read(cx).vault().shelf(provider);
    let mut rows: Vec<OfflineRow> = offline_rows(provider);
    // Downloads and plays from before this list existed have no row: a landed
    // download from a set and a cached song in the history are still found.
    let known: HashSet<String> = rows
        .iter()
        .filter_map(|row| row.track.provider_id().map(str::to_owned))
        .collect();
    for track in downloads.done_tracks() {
        if let Some(id) = track.provider_id()
            && !known.contains(id)
        {
            rows.push(OfflineRow {
                track,
                manual: true,
                seen_at: 0,
            });
        }
    }
    for track in sonora.history.read(cx).tracks() {
        if let Some(id) = track.provider_id()
            && !known.contains(id)
            && !downloads.has(id)
            && shelf.holds_cached(id)
        {
            rows.push(OfflineRow {
                track: track.clone(),
                manual: false,
                seen_at: track.added_at.unwrap_or(0),
            });
        }
    }
    rows.retain(|row| {
        let Some(id) = row.track.provider_id() else {
            return false;
        };
        match row.manual {
            true => downloads.has(id) || shelf.holds_cached(id),
            false => shelf.holds_cached(id),
        }
    });
    rows.sort_by(|a, b| {
        b.manual
            .cmp(&a.manual)
            .then_with(|| b.seen_at.cmp(&a.seen_at))
    });
    let mut tracks: Vec<Track> = rows.into_iter().map(|row| row.track).collect();
    dedupe(&mut tracks);
    tracks
}

/// Every kept offline row of `provider`, newest first.
fn offline_rows(provider: &str) -> Vec<OfflineRow> {
    let Ok(connection) = storage::Database::standard().open() else {
        log::warn!("smart playlists: cannot open the play database");
        return Vec::new();
    };
    ensure_offline_table(&connection);
    let mut statement = match connection.prepare(
        "SELECT manual, seen_at, track FROM offline_tracks WHERE provider = ?
         ORDER BY seen_at DESC",
    ) {
        Ok(statement) => statement,
        Err(error) => {
            log::warn!("smart playlists: cannot read the offline list: {error}");
            return Vec::new();
        }
    };
    let rows = statement.query_map([provider], |row| {
        Ok((
            row.get::<_, i64>(0)? != 0,
            row.get::<_, i64>(1)?,
            row.get::<_, String>(2)?,
        ))
    });
    match rows {
        Ok(rows) => rows
            .filter_map(|row| row.ok())
            .filter_map(|(manual, seen_at, json)| {
                serde_json::from_str::<Track>(&json)
                    .ok()
                    .map(|track| OfflineRow {
                        track,
                        manual,
                        seen_at,
                    })
            })
            .collect(),
        Err(error) => {
            log::warn!("smart playlists: cannot read the offline list: {error}");
            Vec::new()
        }
    }
}

fn ensure_offline_table(connection: &Connection) {
    if let Err(error) = connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS offline_tracks (
            provider TEXT NOT NULL,
            track_id TEXT NOT NULL,
            manual INTEGER NOT NULL,
            seen_at INTEGER NOT NULL,
            track TEXT NOT NULL,
            PRIMARY KEY (provider, track_id)
        );",
    ) {
        log::warn!("smart playlists: cannot create offline_tracks: {error}");
    }
}

/// Keeps `tracks` for the offline list: downloaded on purpose when `manual`,
/// only played otherwise. A manual download is never demoted by a later play,
/// and a play never promotes a cached song to a download. Runs on a blocking
/// thread; it writes the play database directly.
pub(crate) fn remember_offline(tracks: &[Track], provider: &str, manual: bool) {
    let Ok(mut connection) = storage::Database::standard().open() else {
        log::warn!("smart playlists: cannot open the play database");
        return;
    };
    ensure_offline_table(&connection);
    let seen_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_secs() as i64)
        .unwrap_or(0);
    let Ok(transaction) = connection.transaction() else {
        return;
    };
    for track in tracks {
        let Some(id) = track.provider_id() else {
            continue;
        };
        let Ok(json) = serde_json::to_string(track) else {
            continue;
        };
        if let Err(error) = transaction.execute(
            "INSERT INTO offline_tracks (provider, track_id, manual, seen_at, track)
             VALUES (?, ?, ?, ?, ?)
             ON CONFLICT(provider, track_id) DO UPDATE SET
                 manual = MAX(manual, excluded.manual),
                 seen_at = excluded.seen_at,
                 track = excluded.track",
            rusqlite::params![provider, id, manual as i64, seen_at, json],
        ) {
            log::warn!("smart playlists: cannot keep an offline song: {error}");
        }
    }
    if let Err(error) = transaction.commit() {
        log::warn!("smart playlists: cannot keep the offline list: {error}");
    }
}

/// Takes the manual mark off `ids` of `provider`, as their downloads are
/// removed. The row stays, so a copy the played-track cache still holds keeps
/// its place in the offline list, without a download mark.
pub(crate) fn forget_offline_downloads(provider: &str, ids: &[String]) {
    if ids.is_empty() {
        return;
    }
    let Ok(connection) = storage::Database::standard().open() else {
        return;
    };
    ensure_offline_table(&connection);
    for id in ids {
        if let Err(error) = connection.execute(
            "UPDATE offline_tracks SET manual = 0 WHERE provider = ? AND track_id = ?",
            rusqlite::params![provider, id],
        ) {
            log::warn!("smart playlists: cannot unmark an offline song: {error}");
        }
    }
}

/// Takes every manual mark off, as every download is removed.
pub(crate) fn forget_all_offline_downloads() {
    let Ok(connection) = storage::Database::standard().open() else {
        return;
    };
    ensure_offline_table(&connection);
    if let Err(error) = connection.execute("UPDATE offline_tracks SET manual = 0", []) {
        log::warn!("smart playlists: cannot unmark the offline list: {error}");
    }
}

/// Counts one play and keeps the song for the offline list, in the play
/// database. The count is what the most-played list reads, kept apart from the
/// plays log so pruning the log can never lower it.
pub(crate) fn record_play(scope: &str, provider: &str, track: &Track, played_at: i64) {
    let Ok(connection) = storage::Database::standard().open() else {
        log::warn!("history: cannot open the play database");
        return;
    };
    seed_play_counts(&connection);
    if let Some(id) = track.id.as_ref().map(TrackId::to_string)
        && let Err(error) = connection.execute(
            "INSERT INTO play_counts (scope, provider, track_id, count, last_played_at)
             VALUES (?, ?, ?, 1, ?)
             ON CONFLICT(scope, provider, track_id) DO UPDATE SET
                 count = play_counts.count + 1,
                 last_played_at = excluded.last_played_at",
            rusqlite::params![scope, provider, id, played_at],
        )
    {
        log::warn!("history: cannot save play count: {error}");
    }
    drop(connection);
    if track.provider_id().is_some() {
        remember_offline(std::slice::from_ref(track), provider, false);
    }
}
