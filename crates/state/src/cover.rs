use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui::{Context, Entity, Task};
use music::{CoverSize, ItemId, MusicApi, Track};
use sha2::{Digest, Sha256};

use crate::{Io, Playback, Session, SessionEvent, Shelf, join};

/// How many albums' artwork is remembered. Past this an album's art is only loaded again when
/// one of its tracks plays.
const KEPT_ALBUMS: usize = 256;

/// The artwork of one album: the large cover, and the full-resolution one when the provider
/// serves something bigger.
#[derive(Clone)]
struct Art {
    large: String,
    full: Option<String>,
}

/// The large and full-resolution artwork of the shown track, for the surfaces that draw it
/// bigger than a list thumbnail. It follows the track's own art whenever the provider can size
/// it up, so tracks of one album that carry their own art each show it.
pub struct Cover {
    session: Entity<Session>,
    playback: Entity<Playback>,
    album: Option<ItemId>,
    thumbnail: Option<Arc<str>>,
    large: Option<String>,
    full: Option<String>,
    cache: HashMap<ItemId, Art>,
    io: Io,
    task: Option<Task<()>>,
}

impl Cover {
    pub fn new(
        session: Entity<Session>,
        playback: Entity<Playback>,
        io: Io,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&playback, |this, _, cx| this.follow(cx))
            .detach();
        cx.subscribe(&session, |this, _, event, cx| match event {
            SessionEvent::SignedOut => this.forget(cx),
            SessionEvent::SignedIn
            | SessionEvent::Reconnected
            | SessionEvent::WentOffline
            | SessionEvent::LocalChanged => {}
        })
        .detach();

        Self {
            session,
            playback,
            album: None,
            thumbnail: None,
            large: None,
            full: None,
            cache: HashMap::new(),
            io,
            task: None,
        }
    }

    pub fn large(&self) -> Option<&str> {
        self.large.as_deref()
    }

    /// Returns the large artwork only when it belongs to `album`.
    pub fn large_for(&self, album: &ItemId) -> Option<&str> {
        self.large
            .as_deref()
            .filter(|_| self.album.as_ref() == Some(album))
    }

    /// The full-resolution artwork for a cover that fills the screen, only when it belongs to
    /// `album` and the provider serves something bigger than the large one.
    pub fn full_for(&self, album: &ItemId) -> Option<&str> {
        self.full
            .as_deref()
            .filter(|_| self.album.as_ref() == Some(album))
    }

    fn forget(&mut self, cx: &mut Context<Self>) {
        self.task = None;
        self.album = None;
        self.thumbnail = None;
        self.large = None;
        self.full = None;
        self.cache.clear();
        cx.notify();
    }

    /// Follows the shown track. Both covers come straight from the track's thumbnail when the
    /// provider can size it up, and the album's art is loaded only when it cannot. A load
    /// already running for the same album is kept rather than started again.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let (album, thumbnail) = match self.playback.read(cx).shown_track(cx) {
            Some(track) => (track.album_id, track.cover),
            None => (None, None),
        };
        if album == self.album && thumbnail == self.thumbnail {
            return;
        }
        let client = album.as_ref().and_then(|id| self.client(id, cx));
        let derive = |size| client.as_ref()?.cover_at(thumbnail.as_deref()?, size);
        let (large, full) = (derive(CoverSize::Large), derive(CoverSize::Full));
        // A large cover kept on disk answers with no network, where deriving
        // its address needs the signed-in client and loading it needs the
        // provider. Without it the small thumbnail is enlarged and blurry.
        let stored = album
            .as_ref()
            .and_then(|id| stored_art(id, thumbnail.as_deref()));
        if stored.is_none()
            && let (Some(id), Some(large)) = (&album, &large)
            && large.starts_with("http")
        {
            keep_art(
                id.clone(),
                thumbnail.clone(),
                large.clone(),
                full.clone(),
                &self.io,
            );
        }
        self.thumbnail = thumbnail;
        if album != self.album {
            self.task = None;
            self.album = album.clone();
        }

        let cached = album.as_ref().and_then(|id| self.cache.get(id)).cloned();
        self.large = stored
            .as_ref()
            .map(|art| art.large.clone())
            .or(large)
            .or_else(|| cached.as_ref().map(|art| art.large.clone()));
        self.full = stored
            .and_then(|art| art.full)
            .or(full)
            .or_else(|| cached.and_then(|art| art.full));
        cx.notify();

        let Some(id) = album else {
            return;
        };
        if self.large.is_some() || self.task.is_some() {
            return;
        }
        self.load(id, cx);
    }

    fn load(&mut self, id: ItemId, cx: &mut Context<Self>) {
        let Some(client) = self.client(&id, cx) else {
            return;
        };

        let io = self.io.clone();
        let wanted = id.clone();
        self.task = Some(cx.spawn(async move |this, cx| {
            let found = join(io.spawn(async move {
                let large = client.album(wanted.as_str()).await?.album.cover_large;
                let full = large
                    .as_deref()
                    .and_then(|cover| client.cover_at(cover, CoverSize::Full));
                anyhow::Ok(large.map(|large| Art { large, full }))
            }))
            .await;

            this.update(cx, |this, cx| {
                this.task = None;
                match found {
                    Ok(art) => {
                        let Some(art) = art else {
                            return;
                        };
                        if art.large.starts_with("http") {
                            keep_art(
                                id.clone(),
                                this.thumbnail.clone(),
                                art.large.clone(),
                                art.full.clone(),
                                &this.io,
                            );
                        }
                        if this.cache.len() >= KEPT_ALBUMS && !this.cache.contains_key(&id) {
                            let evicted = this.cache.keys().next().cloned();
                            if let Some(evicted) = evicted {
                                this.cache.remove(&evicted);
                            }
                        }
                        this.cache.insert(id.clone(), art.clone());
                        if this.album.as_ref() == Some(&id) && this.large.is_none() {
                            this.large = Some(art.large);
                            let kept = this.full.take();
                            this.full = art.full.or(kept);
                            cx.notify();
                        }
                    }
                    Err(error) => {
                        log::warn!("cover: cannot load {id}: {error:#}");
                        crate::noted(&error, cx);
                    }
                }
            })
            .ok();
        }));
    }

    /// The client that serves album `id`: the local library for a music folder album, the
    /// signed-in provider otherwise.
    fn client(&self, id: &ItemId, cx: &Context<Self>) -> Option<Arc<dyn MusicApi>> {
        self.session.read(cx).client_of(Shelf::of(id))
    }
}

/// Where kept large covers live, beside the downloads in the data folder.
fn covers_dir() -> Option<PathBuf> {
    Some(dirs::data_local_dir()?.join("sonora").join("covers"))
}

fn ensure_covers_table(connection: &rusqlite::Connection) {
    if let Err(error) = connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS large_covers (
            album_id TEXT PRIMARY KEY,
            thumbnail TEXT,
            large TEXT NOT NULL,
            full TEXT
        );",
    ) {
        log::warn!("cover: cannot create large_covers: {error}");
    }
}

/// The large cover kept on disk for `album`, as `file://` addresses, when it
/// was kept for this thumbnail and the files are still there.
fn stored_art(album: &ItemId, thumbnail: Option<&str>) -> Option<Art> {
    let connection = storage::Database::standard().open().ok()?;
    ensure_covers_table(&connection);
    let (kept_thumbnail, large, full) = connection
        .query_row(
            "SELECT thumbnail, large, full FROM large_covers WHERE album_id = ?",
            [album.as_str()],
            |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .ok()?;
    if kept_thumbnail.as_deref() != thumbnail {
        return None;
    }
    let large = file_url(&large)?;
    let full = full.as_deref().and_then(file_url);
    Some(Art { large, full })
}

fn file_url(path: &str) -> Option<String> {
    PathBuf::from(path)
        .is_file()
        .then(|| format!("file://{path}"))
}

/// Keeps the large cover of a track being downloaded, so it is sharp offline
/// even if the song is never played online. Deriving the large address needs
/// the provider client; without one the album page is asked, as in `load`.
pub(crate) fn keep_large(track: &Track, client: Option<Arc<dyn MusicApi>>, io: &Io) {
    let (Some(album), Some(thumbnail)) = (&track.album_id, &track.cover) else {
        return;
    };
    if !thumbnail.starts_with("http") || stored_art(album, track.cover.as_deref()).is_some() {
        return;
    }
    let album = album.clone();
    let thumbnail = thumbnail.clone();
    let io = io.clone();
    io.spawn(async move {
        let derived = client
            .as_ref()
            .and_then(|client| client.cover_at(&thumbnail, CoverSize::Large));
        let full = client
            .as_ref()
            .and_then(|client| client.cover_at(&thumbnail, CoverSize::Full));
        let large = match derived {
            Some(large) => Some(large),
            None => match client {
                Some(client) => client
                    .album(album.as_str())
                    .await
                    .ok()
                    .and_then(|detail| detail.album.cover_large),
                None => None,
            },
        };
        if let Some(large) = large.filter(|large| large.starts_with("http")) {
            store_art(&album, Some(&*thumbnail), &large, full.as_deref()).await;
        }
    });
}

/// Fetches and keeps a large cover whose address is already known.
fn keep_art(
    album: ItemId,
    thumbnail: Option<Arc<str>>,
    large: String,
    full: Option<String>,
    io: &Io,
) {
    let io = io.clone();
    io.spawn(async move {
        store_art(&album, thumbnail.as_deref(), &large, full.as_deref()).await;
    });
}

/// Downloads the large (and full) cover and records where they landed. A cover
/// already kept for this album and thumbnail is left alone.
async fn store_art(album: &ItemId, thumbnail: Option<&str>, large: &str, full: Option<&str>) {
    if stored_art(album, thumbnail).is_some() {
        return;
    }
    let Some(dir) = covers_dir() else {
        return;
    };
    let Some(large_path) = fetch_cover(&dir, album, "large", large).await else {
        return;
    };
    let full_path = match full.filter(|full| *full != large && full.starts_with("http")) {
        Some(full) => fetch_cover(&dir, album, "full", full).await,
        None => None,
    };
    let Ok(connection) = storage::Database::standard().open() else {
        return;
    };
    ensure_covers_table(&connection);
    if let Err(error) = connection.execute(
        "INSERT INTO large_covers (album_id, thumbnail, large, full) VALUES (?, ?, ?, ?)
         ON CONFLICT(album_id) DO UPDATE SET
             thumbnail = excluded.thumbnail,
             large = excluded.large,
             full = excluded.full",
        rusqlite::params![
            album.as_str(),
            thumbnail,
            large_path.to_string_lossy(),
            full_path.as_ref().map(|path| path.to_string_lossy()),
        ],
    ) {
        log::warn!("cover: cannot record the kept large cover: {error}");
    }
}

/// One cover image fetched into `dir`, named for its album so a later cover
/// for the same album replaces it. Nothing is kept past a sane size or when
/// the answer is not an image.
async fn fetch_cover(dir: &PathBuf, album: &ItemId, kind: &str, url: &str) -> Option<PathBuf> {
    const MAX_COVER_BYTES: usize = 16 * 1024 * 1024;
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .build()
        .ok()?;
    let mut response = client.get(url).send().await.ok()?;
    if !response.status().is_success()
        || response
            .content_length()
            .is_some_and(|length| length > MAX_COVER_BYTES as u64)
    {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len() + chunk.len() > MAX_COVER_BYTES {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    let extension = match image::guess_format(&bytes).ok()? {
        image::ImageFormat::Png => "png",
        image::ImageFormat::WebP => "webp",
        _ => "jpg",
    };
    let mut hasher = Sha256::new();
    hasher.update(album.as_str().as_bytes());
    let digest = hasher.finalize();
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    let name = format!("{hex}-{kind}.{extension}");
    std::fs::create_dir_all(dir).ok()?;
    let path = dir.join(name);
    std::fs::write(&path, &bytes).ok()?;
    Some(path)
}
