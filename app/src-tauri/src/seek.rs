use std::{
    collections::HashMap,
    fs::{self, OpenOptions},
    io::{self, BufReader, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    time::{Duration, Instant, UNIX_EPOCH},
};

use base64::Engine;
use serde_json::{Value, json};
use tauri::{AppHandle, Manager};

use crate::{
    browse::{self, Category},
    index::{Index, Standing},
    store,
    thumbnail::PreviewServer,
    vectors,
};
#[allow(dead_code)]
#[path = "../../../seek/src/time.rs"]
mod time;
#[path = "../../../seek/src/wire.rs"]
pub(crate) mod wire;
use wire::*;

#[link(name = "advapi32")]
unsafe extern "system" {
    #[link_name = "SystemFunction036"]
    fn system_random(buffer: *mut u8, bytes: u32) -> u8;
}

const READ_TIME: Duration = Duration::from_secs(3);

pub struct Server(PathBuf);

impl Server {
    pub fn start(app: AppHandle, dir: &Path, previews: PreviewServer) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let mut bytes = [0; 32];
        if unsafe { system_random(bytes.as_mut_ptr(), bytes.len() as u32) } == 0 {
            return Err(io::Error::other("system random bytes unavailable"));
        }
        let endpoint = Endpoint {
            v: VERSION,
            port: listener.local_addr()?.port(),
            key: bytes.into_iter().map(|byte| format!("{byte:02x}")).collect(),
            pid: std::process::id(),
        };
        let path = dir.join("seek.json");
        let partial = dir.join(format!("seek.{}.partial", endpoint.pid));
        let result = (|| {
            let mut file = OpenOptions::new().write(true).create_new(true).open(&partial)?;
            file.write_all(&serde_json::to_vec(&endpoint)?)?;
            drop(file);
            fs::rename(&partial, &path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&partial);
            result?;
        }
        let data = dir.to_owned();
        let started = std::thread::Builder::new().name("seek".into()).spawn(move || {
            crate::power::give_way();
            for stream in listener.incoming() {
                let Ok(stream) = stream else { break };
                let index = app.state::<Index>();
                serve_one(stream, &endpoint.key, |action| answer(action, &index, &data, &previews));
                index.seek_end();
            }
        });
        if let Err(error) = started {
            let _ = fs::remove_file(&path);
            return Err(error);
        }
        Ok(Self(path))
    }

    pub fn close(&self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn serve_one(mut stream: TcpStream, key: &str, answer: impl FnOnce(Action) -> Result<Value, String>) {
    let reply = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| receive(&stream, key).and_then(answer)))
        .unwrap_or_else(|_| Err("Mesa could not finish answering this seek request".into()))
        .unwrap_or_else(|error| json!({ "v": VERSION, "error": error }));
    if let Ok(mut bytes) = serde_json::to_vec(&reply) {
        if bytes.len() >= MAX_REPLY {
            bytes = br#"{"v":1,"error":"Reply too large; try a smaller -c"}"#.to_vec();
        }
        bytes.push(b'\n');
        let _ = stream.set_write_timeout(Some(READ_TIME));
        let _ = stream.write_all(&bytes);
    }
}

struct Within<'a>(&'a TcpStream, Instant);

impl Read for Within<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.1.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.0.set_read_timeout(Some(left))?;
        self.0.read(buf)
    }
}

fn receive(stream: &TcpStream, key: &str) -> Result<Action, String> {
    let bytes = wire::line(BufReader::new(Within(stream, Instant::now() + READ_TIME)), MAX_REQUEST)
        .map_err(|_| "Invalid request line".to_owned())?;
    decode(&bytes, key)
}

fn decode(bytes: &[u8], key: &str) -> Result<Action, String> {
    let envelope: Value = serde_json::from_slice(bytes).map_err(|_| "Invalid request")?;
    if envelope["v"].as_u64() != Some(u64::from(VERSION)) {
        return Err("Unsupported seek protocol version".into());
    }
    let given = envelope["key"].as_str().unwrap_or_default().as_bytes();
    let difference = key
        .bytes()
        .enumerate()
        .fold(given.len() ^ key.len(), |difference, (at, byte)| {
            difference | usize::from(byte ^ given.get(at).copied().unwrap_or(0))
        });
    if std::hint::black_box(difference) != 0 {
        return Err("Wrong seek key".into());
    }
    let action: Request = serde_json::from_value(envelope).map_err(|_| "Invalid request")?;
    Ok(action.action)
}

fn answer(action: Action, index: &Index, data: &Path, previews: &PreviewServer) -> Result<Value, String> {
    match action {
        Action::Status => status(index, data),
        Action::Search(query) => {
            let results = search(index, data, &query)?;
            let mut reply = serde_json::to_value(&results).map_err(|e| e.to_string())?;
            reply["v"] = VERSION.into();
            Ok(reply)
        }
        Action::Sheet { items } => {
            if items.is_empty() || items.len() > MAX_TILES {
                return Err("A sheet takes 1 to 40 files".into());
            }
            sheet(&items, previews)
        }
    }
}

fn changed(path: &Path) -> Option<i64> {
    let elapsed = fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?;
    i64::try_from(elapsed.as_millis()).ok()
}

fn updated(data: &Path) -> Option<i64> {
    ["mesa.db", "mesa.db-wal", "vectors-1.bin"]
        .iter()
        .filter_map(|name| changed(&data.join(name)))
        .max()
}

fn status(index: &Index, data: &Path) -> Result<Value, String> {
    let kinds = [
        ("image", "photos", Category::Image),
        ("video", "videos", Category::Video),
        ("doc", "documents", Category::Document),
        ("audio", "audio files", Category::Audio),
        ("code", "code files", Category::Code),
    ];
    let mut counts = serde_json::Map::new();
    let mut certain = Vec::new();
    for (key, name, category) in kinds {
        let count = index.count_of_type(category)?;
        counts.insert(key.into(), count.into());
        certain.push(format!("{count} {name}"));
    }
    let standing = match index.standing() {
        Standing::AtOnce | Standing::Running => "indexing",
        Standing::Waiting => "waiting",
        Standing::Stopped => "stopped",
        Standing::UpToDate => "up to date",
    };
    let last = updated(data);
    let shown = last.and_then(time::local_label).unwrap_or_else(|| "unknown".into());
    let folders: Vec<String> = index.indexed_roots().iter().map(|p| p.display().to_string()).collect();
    Ok(json!({
        "v": VERSION, "counts": counts, "updated_ms": last, "standing": standing, "folders": folders,
        "text": format!("Contents (Mesa): {}\nLast updated {shown}; Mesa is {standing}\nFolders: {}",
            certain.join(", "), folders.join("; ")),
    }))
}

fn search(index: &Index, data: &Path, query: &Query) -> Result<Results, String> {
    if !(1..=MAX_HITS).contains(&query.count) || (query.names && query.like.is_some()) {
        return Err("Invalid search options".into());
    }
    let mut filter = store::Filter {
        from_ms: query.from,
        to_ms: query.to,
        hide_programs: !query.all,
        ..store::Filter::default()
    };
    match query.kind.as_deref() {
        Some("seen") => filter.visual = true,
        Some("image") => filter.category = Some(Category::Image),
        Some("video") => filter.category = Some(Category::Video),
        Some("doc") => filter.category = Some(Category::Document),
        Some("folder") if query.names => {}
        None => {}
        _ => return Err("Invalid search kind".into()),
    }
    if let Some(folder) = &query.folder {
        filter.folder = index.seek_store().folder_id(folder)?;
        if filter.folder.is_none() {
            return Err(format!(
                "Mesa has not indexed that folder: {}. By name with Arke: seek -n <name> -in <folder>",
                folder.display()
            ));
        }
    }
    if query.names {
        return names(index, query, filter);
    }
    let example = if let Some(path) = &query.like {
        let stored = index.seek_store().seek_example(path);
        let (id, category, record) = match stored {
            Ok(Some(example)) => example,
            Ok(None) => {
                return Err(format!(
                    "Mesa has not indexed this file, so nothing can be compared with it: {}",
                    path.display()
                ));
            }
            Err(error) => return fallback(index, query, filter, error.to_string()),
        };
        if query.kind.is_none() {
            if matches!(category, Category::Image | Category::Video) {
                filter.visual = true;
            } else {
                filter.category = Some(category);
            }
        }
        filter.except = Some(id);
        Some(record)
    } else {
        None
    };
    content_search(index, data, query, filter, example).or_else(|error| fallback(index, query, filter, error))
}

fn names(index: &Index, query: &Query, filter: store::Filter) -> Result<Results, String> {
    let mut results = Results::default();
    name_search(&index.seek_store(), query, filter, &mut results)?;
    results
        .notes
        .push("By name, only folders indexed by Mesa are covered. Arke searches the whole PC".into());
    Ok(results)
}

fn fallback(index: &Index, query: &Query, filter: store::Filter, error: String) -> Result<Results, String> {
    let note = format!("By name only, contents could not be searched: {error}");
    let mut query = query.clone();
    if query.text.is_empty()
        && let Some(stem) = query.like.as_deref().and_then(Path::file_stem)
    {
        query.text = stem.to_string_lossy().into_owned();
    }
    let mut results =
        names(index, &query, filter).map_err(|failure| format!("{note}. Mesa name search also failed: {failure}"))?;
    results.notes.insert(0, note);
    Ok(results)
}

fn content_search(
    index: &Index,
    data: &Path,
    query: &Query,
    filter: store::Filter,
    example: Option<vectors::Record>,
) -> Result<Results, String> {
    let mut results = Results::default();
    if query.text.is_empty() && example.is_none() {
        // A folder, kind, or date without words browses newest indexed files.
        let store = index.seek_store();
        let ranked = store.newest(filter)?;
        if !query.all {
            program_note(
                &mut results,
                store
                    .newest(store::Filter {
                        hide_programs: false,
                        ..filter
                    })?
                    .len()
                    - ranked.len(),
            );
        }
        results.found = ranked.len();
        let mut folding = Folding::default();
        for batch in ranked.chunks(64) {
            for hit in store.hits(batch)? {
                if browse::is_file_like(&hit.path) {
                    folding.add(&mut results, hit, None, query.count, query.each);
                }
            }
            if fold_enough(&results, query, folding.seen) {
                break;
            }
        }
    } else {
        let (mut page, close) = index.seek_start(&query.text, filter, example)?;
        results.found = close;
        let take = if close == 0 { query.count.min(5) } else { query.count };
        let mut folding = Folding::default();
        loop {
            let more = if close == 0 { page.more } else { page.more_close };
            for hit in page.hits {
                let record = if !query.each && matches!(hit.category, Category::Image | Category::Video) {
                    index.seek_store().seek_record(&hit)?
                } else {
                    None
                };
                folding.add(&mut results, hit, record, take, query.each);
            }
            if !more
                || (close == 0 && (results.hits.len() >= take || folding.seen >= 200))
                || fold_enough(&results, query, folding.seen)
            {
                break;
            }
            page = index.search_more(page.id)?;
        }
        results.guesses = close == 0 && !results.hits.is_empty();
    }
    if (results.guesses || results.hits.is_empty())
        && let Some(last) = updated(data)
        && query.to.is_none_or(|until| until > last)
        && let Some(last) = time::local_label(last)
    {
        results.notes.push(format!(
            "Maybe not indexed yet: Mesa's index is from {last}. By name: seek -n <name>"
        ));
    }
    Ok(results)
}

fn fold_enough(results: &Results, query: &Query, seen: usize) -> bool {
    results.hits.len() >= query.count && (query.each || seen >= query.count * 20)
}

fn program_note(results: &mut Results, hidden: usize) {
    if hidden > 0 {
        results.notes.push(format!("{hidden} more in program folders: -all"));
    }
}

fn name_search(
    store: &store::Store,
    query: &Query,
    filter: store::Filter,
    results: &mut Results,
) -> Result<(), String> {
    if query.kind.as_deref() == Some("folder") {
        for path in store.seek_folders(&query.text, filter.folder)? {
            if !query.all && wire::program_path(&path.to_string_lossy(), query.folder.as_deref(), true) {
                continue;
            }
            if !path.is_dir() {
                continue;
            }
            if (filter.from_ms.is_some() || filter.to_ms.is_some())
                && !changed(&path).is_some_and(|at| {
                    filter.from_ms.is_none_or(|from| at >= from) && filter.to_ms.is_none_or(|to| at < to)
                })
            {
                continue;
            }
            results.found += 1;
            if results.hits.len() < query.count {
                let path = path.to_string_lossy();
                results.hits.push(Hit {
                    path: format!("{}\\", path.trim_end_matches('\\')),
                    kind: "folder".into(),
                    ..Hit::default()
                });
            }
        }
    } else {
        let ranked = store.seek_names(&query.text, filter)?;
        if !query.all {
            program_note(
                results,
                store
                    .seek_names(
                        &query.text,
                        store::Filter {
                            hide_programs: false,
                            ..filter
                        },
                    )?
                    .len()
                    - ranked.len(),
            );
        }
        results.found = ranked.len();
        for batch in ranked.chunks(64) {
            for hit in store.hits(batch)? {
                if browse::is_file_like(&hit.path) {
                    results.hits.push(to_hit(hit));
                    if results.hits.len() == query.count {
                        return Ok(());
                    }
                }
            }
        }
    }
    Ok(())
}

#[derive(Default)]
struct Folding {
    seen: usize,
    copies: HashMap<(String, u64), usize>,
    looks: Vec<(vectors::Record, usize)>,
}

impl Folding {
    fn add(
        &mut self,
        results: &mut Results,
        hit: store::Hit,
        record: Option<vectors::Record>,
        take: usize,
        each: bool,
    ) {
        self.seen += 1;
        let name = (
            hit.path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            hit.size,
        );
        if !each {
            let twin = self.copies.get(&name).copied().or_else(|| {
                let query = vectors::to_floats(record.as_ref()?);
                self.looks
                    .iter()
                    .map(|(look, at)| (vectors::similarity(&query, look), *at))
                    .filter(|(score, _)| *score >= 0.96)
                    .max_by(|a, b| a.0.total_cmp(&b.0))
                    .map(|(_, at)| at)
            });
            if let Some(at) = twin {
                let copies = results.hits[at].copies.get_or_insert(0);
                *copies += 1;
                return;
            }
        }
        let at = results.hits.len();
        if at == take {
            return;
        }
        if !each {
            self.copies.insert(name, at);
            if let Some(record) = record {
                self.looks.push((record, at));
            }
        }
        results.hits.push(to_hit(hit));
    }
}

fn to_hit(hit: store::Hit) -> Hit {
    let kind = match hit.category {
        Category::Image => "image",
        Category::Video => "video",
        Category::Document => "doc",
        Category::Audio => "audio",
        Category::Code => "code",
    };
    let ms = matches!(hit.category, Category::Video | Category::Audio)
        .then_some(hit.why.at)
        .flatten();
    let page = (hit.category == Category::Document
        && hit.path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("pdf")))
    .then_some(hit.why.at)
    .flatten()
    .filter(|&page| page > 0);
    let at = ms
        .map(wire::clock)
        .or_else(|| page.filter(|&page| page > 1).map(|page| format!("p{page}")));
    Hit {
        path: hit.path.to_string_lossy().into_owned(),
        kind: kind.into(),
        at,
        ms,
        page,
        copies: None,
        size: Some(hit.size),
    }
}

const TILE_WIDTH: u32 = 320;
const TILE_HEIGHT: u32 = 200;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum TileSource {
    #[default]
    Empty,
    Cover,
    Exact,
}

#[derive(Default)]
struct Tile {
    source: TileSource,
    picture: Option<image::DynamicImage>,
    elapsed_ms: u64,
}

impl Tile {
    fn update(&mut self, source: TileSource, picture: image::DynamicImage, elapsed_ms: u64) {
        if source > self.source {
            *self = Self {
                source,
                picture: Some(picture),
                elapsed_ms,
            };
        }
    }
}

fn timed_video(item: &SheetItem) -> bool {
    item.ms.is_some() && item.path.to_str().and_then(browse::category_of) == Some(Category::Video)
}

fn tile_batches(items: &[SheetItem], positions: impl IntoIterator<Item = usize>) -> Vec<Vec<usize>> {
    let mut batches = Vec::<Vec<usize>>::new();
    let mut volumes = HashMap::new();
    for at in positions {
        let item = &items[at];
        if timed_video(item) {
            let volume = item
                .path
                .components()
                .next()
                .map(|prefix| prefix.as_os_str().to_string_lossy().to_lowercase());
            let batch = volumes.entry(volume).or_insert_with(|| {
                batches.push(Vec::new());
                batches.len() - 1
            });
            batches[*batch].push(at);
        } else {
            batches.push(vec![at]);
        }
    }
    batches
}

struct TileWork<'a> {
    items: &'a [SheetItem],
    exact_ready: &'a [std::sync::atomic::AtomicBool],
    start: Instant,
    deadline: Instant,
}

impl TileWork<'_> {
    fn draw(
        &self,
        batches: &[Vec<usize>],
        source: TileSource,
        sender: std::sync::mpsc::Sender<(usize, TileSource, image::DynamicImage, u64)>,
    ) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        if batches.is_empty() {
            return;
        }
        use crate::reader::SheetReader;
        // Media Foundation can take down a process with several readers active.
        // Keep timed videos isolated across volumes, and leave ordinary previews pooled.
        let isolated = batches.iter().flatten().any(|&at| timed_video(&self.items[at]));
        let shared = if isolated {
            None
        } else {
            let Some(reader) = SheetReader::open(self.deadline) else {
                return;
            };
            Some(reader)
        };
        let next = AtomicUsize::new(0);
        let cover = source == TileSource::Cover;
        std::thread::scope(|scope| {
            for _ in 0..batches.len().min(4) {
                let (sender, shared, next) = (&sender, shared.as_ref(), &next);
                scope.spawn(move || {
                    let mut own = None::<SheetReader>;
                    while Instant::now() < self.deadline {
                        let Some(batch) = batches.get(next.fetch_add(1, Ordering::Relaxed)) else {
                            break;
                        };
                        for &at in batch {
                            let cancelled = || cover && self.exact_ready[at].load(Ordering::Relaxed);
                            if cancelled() {
                                continue;
                            }
                            if isolated && own.as_ref().is_none_or(|reader| !reader.alive()) {
                                own = SheetReader::open(self.deadline);
                            }
                            let Some(reader) = shared.or(own.as_ref()) else { break };
                            if let Some(picture) = reader
                                .tile(&self.items[at], TILE_WIDTH, cover, &cancelled)
                                .and_then(|bytes| image::load_from_memory(&bytes).ok())
                            {
                                let _ = sender.send((at, source, picture, self.start.elapsed().as_millis() as u64));
                            }
                        }
                    }
                });
            }
        });
    }
}

fn sheet(items: &[SheetItem], previews: &PreviewServer) -> Result<Value, String> {
    use image::{Rgb, RgbImage, codecs::jpeg::JpegEncoder, imageops};
    use std::sync::atomic::{AtomicBool, Ordering};
    const BAR: u32 = 20;
    let start = Instant::now();
    let deadline = start + Duration::from_secs(19);
    let mut tiles: Vec<_> = items
        .iter()
        .map(|item| {
            let mut tile = Tile::default();
            if item.ms.is_none()
                && item.page.is_none_or(|page| page <= 1)
                && let Some(picture) = previews
                    .cached_for_seek(&item.path)
                    .and_then(|bytes| image::load_from_memory(&bytes).ok())
            {
                tile.update(TileSource::Exact, picture, 0);
            }
            tile
        })
        .collect();

    let pending = tiles.iter().enumerate().filter_map(|(at, tile)| {
        tile.picture
            .as_ref()
            .is_none_or(|p| p.width().max(p.height()) < TILE_HEIGHT)
            .then_some(at)
    });
    let exact = tile_batches(items, pending);
    let covers = tile_batches(items, (0..items.len()).filter(|&at| timed_video(&items[at])));
    let exact_ready: Vec<_> = items.iter().map(|_| AtomicBool::new(false)).collect();
    let work = TileWork {
        items,
        exact_ready: &exact_ready,
        start,
        deadline,
    };
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let deliver_covers = send.clone();
        scope.spawn(|| work.draw(&covers, TileSource::Cover, deliver_covers));
        scope.spawn(|| work.draw(&exact, TileSource::Exact, send));
        while let Ok((at, source, picture, elapsed)) =
            receive.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            if source == TileSource::Exact {
                exact_ready[at].store(true, Ordering::Relaxed);
            }
            let tile = &mut tiles[at];
            if tile.source == TileSource::Exact && tile.elapsed_ms == 0 && source == TileSource::Exact {
                // A freshly drawn tile is preferable to a small cached preview.
                *tile = Tile {
                    source,
                    picture: Some(picture),
                    elapsed_ms: elapsed,
                };
            } else {
                tile.update(source, picture, elapsed);
            }
        }
    });
    let finished = start.elapsed().as_millis() as u64;
    let covers: Vec<_> = tiles
        .iter()
        .enumerate()
        .filter_map(|(at, tile)| (tile.source == TileSource::Cover).then(|| (at + 1).to_string()))
        .collect();
    let telemetry: Vec<_> = tiles
        .iter()
        .map(|tile| {
            let elapsed = if tile.source == TileSource::Empty {
                finished
            } else {
                tile.elapsed_ms
            };
            json!({"source": tile.source, "ms": elapsed})
        })
        .collect();

    let columns = (items.len() as u32).min(4);
    let rows = (items.len() as u32).div_ceil(columns);
    let mut grid = RgbImage::from_pixel(columns * TILE_WIDTH, rows * (TILE_HEIGHT + BAR), Rgb([19, 21, 24]));
    for (at, tile) in tiles.into_iter().enumerate() {
        let left = at as u32 % columns * TILE_WIDTH;
        let top = at as u32 / columns * (TILE_HEIGHT + BAR);
        if let Some(picture) = tile.picture {
            let small = picture
                .resize(TILE_WIDTH - 4, TILE_HEIGHT - 4, imageops::FilterType::Triangle)
                .into_rgb8();
            imageops::replace(
                &mut grid,
                &small,
                i64::from(left + (TILE_WIDTH - small.width()) / 2),
                i64::from(top + (TILE_HEIGHT - small.height()) / 2),
            );
        } else {
            for step in 0..10 {
                grid.put_pixel(
                    left + TILE_WIDTH / 2 - 5 + step,
                    top + TILE_HEIGHT / 2,
                    Rgb([95, 103, 109]),
                );
            }
        }
        draw_number(&mut grid, left + 7, top + TILE_HEIGHT + 4, at + 1);
    }
    let mut bytes = Vec::new();
    JpegEncoder::new_with_quality(&mut bytes, 85)
        .encode_image(&grid)
        .map_err(|e| e.to_string())?;
    let mut reply = json!({
        "v": VERSION,
        "sheet": base64::engine::general_purpose::STANDARD.encode(bytes),
        "tiles": telemetry,
    });
    if !covers.is_empty() {
        reply["note"] = format!("Video covers instead of the found moment: {}", covers.join(", ")).into();
    }
    Ok(reply)
}

fn draw_number(grid: &mut image::RgbImage, x: u32, y: u32, number: usize) {
    const DIGITS: [u16; 10] = [
        0b111_101_101_101_111,
        0b010_110_010_010_111,
        0b111_001_111_100_111,
        0b111_001_111_001_111,
        0b101_101_111_001_001,
        0b111_100_111_001_111,
        0b111_100_111_101_111,
        0b111_001_010_010_010,
        0b111_101_111_101_111,
        0b111_101_111_001_111,
    ];
    for (digit, byte) in number.to_string().bytes().enumerate() {
        let bits = DIGITS[usize::from(byte - b'0')];
        for pixel in 0..15 {
            if bits & (1 << (14 - pixel)) != 0 {
                for dy in 0..2 {
                    for dx in 0..2 {
                        grid.put_pixel(
                            x + digit as u32 * 8 + pixel % 3 * 2 + dx,
                            y + pixel / 3 * 2 + dy,
                            image::Rgb([235, 238, 242]),
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_jobs_are_serial_on_each_volume_and_independent_between_volumes() {
        let items = [
            SheetItem {
                path: r"H:\one.mp4".into(),
                ms: Some(0),
                page: None,
            },
            SheetItem {
                path: r"T:\two.mov".into(),
                ms: Some(1000),
                page: None,
            },
            SheetItem {
                path: r"h:\three.mp4".into(),
                ms: Some(2000),
                page: None,
            },
            SheetItem {
                path: r"T:\picture.jpg".into(),
                ms: None,
                page: None,
            },
        ];
        assert_eq!(tile_batches(&items, 0..items.len()), vec![vec![0, 2], vec![1], vec![3]]);
    }

    #[test]
    fn a_finished_video_frame_supersedes_its_cover_in_either_order() {
        let picture = || image::DynamicImage::new_rgb8(1, 1);
        let mut tile = Tile::default();
        tile.update(TileSource::Cover, picture(), 20);
        assert_eq!(tile.source, TileSource::Cover);
        tile.update(TileSource::Exact, picture(), 50);
        tile.update(TileSource::Cover, picture(), 60);
        assert_eq!((tile.source, tile.elapsed_ms), (TileSource::Exact, 50));
    }

    #[test]
    fn a_panicking_answer_keeps_the_listener_alive() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for (i, connection) in listener.incoming().take(2).enumerate() {
                serve_one(connection.unwrap(), "test", |_| {
                    assert_ne!(i, 0, "test panic in the answer");
                    Ok(json!({"v": VERSION, "text": "ready"}))
                });
            }
        });
        let ask = || {
            let mut stream = TcpStream::connect(address).unwrap();
            stream.set_read_timeout(Some(READ_TIME)).unwrap();
            stream
                .write_all(b"{\"v\":1,\"key\":\"test\",\"op\":\"status\"}\n")
                .unwrap();
            serde_json::from_slice::<Value>(&wire::line(BufReader::new(stream), MAX_REPLY).unwrap()).unwrap()
        };
        assert!(ask()["error"].is_string());
        assert_eq!(ask()["text"], "ready");
        server.join().unwrap();
    }

    #[test]
    fn validates_key_and_version_before_action() {
        assert!(matches!(
            decode(br#"{"v":1,"key":"abcd","op":"status"}"#, "abcd"),
            Ok(Action::Status)
        ));
        assert_eq!(
            decode(br#"{"v":1,"key":"abce","op":"status"}"#, "abcd").err().unwrap(),
            "Wrong seek key"
        );
        assert_eq!(
            decode(br#"{"v":1,"key":"abc","op":"status"}"#, "abcd").err().unwrap(),
            "Wrong seek key"
        );
        assert_eq!(
            decode(br#"{"v":9,"key":"abcd","op":"status"}"#, "abcd").err().unwrap(),
            "Unsupported seek protocol version"
        );
    }
}
