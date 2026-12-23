mod ffi;
mod validation;

use ffi::{Handle, Params, Result, Session};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::Path;
use std::rc::Rc;
use std::sync::{mpsc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

const CONTROL_POLL_INTERVAL: Duration = Duration::from_millis(25);
const METADATA_CACHE_TTL: Duration = Duration::from_secs(300);
const METADATA_QUEUE_TIMEOUT: Duration = Duration::from_secs(5);
const PRIORITY_APPLY_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_METADATA_JOBS: usize = 2;
const MAX_METADATA_CACHE_ENTRIES: usize = 128;
const MAX_TORRENT_FILES: i32 = 100_000;
const DEFAULT_FILE_PRIORITY: u8 = 4;
const SEEDING_STATE: i32 = 5;

type Reply = oneshot::Sender<Result<Value>>;
struct Request {
    method: String,
    params: Value,
    reply: Reply,
}
enum Command {
    Request(Request),
    Shutdown,
}

fn selection_priorities(indices: &[i64], count: i32) -> Result<Vec<u8>> {
    if indices.iter().any(|i| *i < 0 || *i >= count as i64) {
        return Err("invalid_file_indices".into());
    }
    if indices.is_empty() {
        return Err("empty_selection".into());
    }
    let mut values = vec![0; count as usize];
    for index in indices {
        values[*index as usize] = 1;
    }
    Ok(values)
}
fn selection_is_applied(handle: &Handle, indices: Option<&[i64]>) -> Result<bool> {
    let Some(indices) = indices else {
        return Ok(true);
    };
    if handle.status()?.metadata == 0 {
        return Ok(false);
    }
    let (_, _, count) = handle.info()?;
    match selection_priorities(indices, count) {
        Ok(values) => handle.priorities_match(&values),
        Err(_) => Ok(false),
    }
}
/// Keeps every sandbox out of a folder until it is dropped.
pub type FolderHold = Box<dyn std::any::Any>;
type FolderGuard = Box<dyn Fn(&Path, &Path) -> Result<FolderHold> + Send + Sync>;

static FOLDER_GUARD: OnceLock<FolderGuard> = OnceLock::new();

/// Asked with the downloads folder and the name of a torrent, before the engine
/// opens a file there. Without a guard no torrent starts.
pub fn set_folder_guard(
    guard: impl Fn(&Path, &Path) -> Result<FolderHold> + Send + Sync + 'static,
) {
    let _ = FOLDER_GUARD.set(Box::new(guard));
}

fn enter(save_path: &str, handle: &Handle) -> Result<FolderHold> {
    let guard = FOLDER_GUARD
        .get()
        .ok_or("the torrent engine has no folder guard")?;
    guard(Path::new(save_path), Path::new(&handle.info()?.0))
}

struct Download {
    handle: Rc<Handle>,
    selected_size: Option<i64>,
    save_path: String,
    /// The torrent is in the finder, because its name is not known yet.
    pending: Option<Pending>,
    /// Present while the engine can have files of the torrent open.
    hold: Option<FolderHold>,
}
/// How to add the torrent in its own folder.
struct Pending {
    magnet: String,
    seed: bool,
    selective: bool,
    trackers: Vec<String>,
}
enum JobKind {
    Files {
        hash: String,
    },
    Selection {
        game: String,
        indices: Vec<i64>,
        priorities: Option<Vec<u8>>,
        activate: bool,
    },
}
struct Job {
    handle: Rc<Handle>,
    kind: JobKind,
    deadline: Instant,
    reply: Reply,
}
struct Waiting {
    request: Request,
    deadline: Instant,
}
struct Cached {
    value: Value,
    created: Instant,
}
struct Pooled {
    handle: Rc<Handle>,
    delete_partfile: bool,
    save_path: String,
}
struct Engine {
    downloads: BTreeMap<String, Download>,
    jobs: Vec<Job>,
    waiting: VecDeque<Waiting>,
    cache: HashMap<String, Cached>,
    pool: Vec<Pooled>,
    active: Option<String>,
    /// The active download that the engine gave up, and why.
    failed: Option<String>,
    fallback_trackers: Vec<String>,
    port: u16,
    limit: i32,
    // Drop last, after every handle. Its destructor can wait for disk/network IO.
    session: Session,
    /// Has the torrents without a known name. It has no storage: libtorrent makes
    /// links and empty files as soon as it has the metadata, before a check.
    finder: Session,
}
/// The save path of a torrent in the finder. Nothing is written there.
const FINDER: &str = "/hydra-finder";
impl Engine {
    fn new(port: u16) -> Result<Self> {
        Ok(Self {
            failed: None,
            session: Session::new(port, true)?,
            finder: Session::new(0, false)?,
            port,
            limit: 0,
            active: None,
            downloads: BTreeMap::new(),
            jobs: vec![],
            waiting: VecDeque::new(),
            cache: HashMap::new(),
            pool: vec![],
            fallback_trackers: serde_json::from_str(include_str!("trackers.json"))
                .map_err(|_| "internal_error")?,
        })
    }
    fn run(&mut self, receiver: mpsc::Receiver<Command>) {
        loop {
            match receiver.recv_timeout(CONTROL_POLL_INTERVAL) {
                Ok(Command::Request(request)) => self.dispatch(request),
                Ok(Command::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => (),
            }
            self.poll();
        }
        for job in self.jobs.drain(..) {
            let _ = job.reply.send(Err("torrent_shutdown".into()));
        }
        for waiting in self.waiting.drain(..) {
            let _ = waiting.request.reply.send(Err("torrent_shutdown".into()));
        }
        for command in receiver.try_iter() {
            if let Command::Request(r) = command {
                let _ = r.reply.send(Err("torrent_shutdown".into()));
            }
        }
        self.downloads.clear();
        self.pool.clear();
    }
    fn session_of(&self, path: &str) -> &Session {
        match path == FINDER {
            true => &self.finder,
            false => &self.session,
        }
    }
    /// Pauses the torrent and gives its folder free. On an error the engine can
    /// still have a file open, so the folder stays held.
    fn stop(session: &Session, download: &mut Download) -> Result<()> {
        download.handle.pause()?;
        if download.hold.is_some() {
            session.close_files(&download.handle)?;
            download.hold = None;
        }
        Ok(())
    }
    /// Moves each torrent whose name is known now to its own folder.
    fn place(&mut self) {
        let known = |(_, d): &(&String, &Download)| {
            d.pending.is_some() && d.handle.status().is_ok_and(|status| status.metadata != 0)
        };
        let ready: Vec<String> = self
            .downloads
            .iter()
            .filter(known)
            .map(|(game, _)| game.clone())
            .collect();
        for game in ready {
            let Err(error) = self.place_one(&game) else {
                continue;
            };
            log::error!("Torrent of {game} not started: {error}");
            for job in std::mem::take(&mut self.jobs) {
                match &job.kind {
                    JobKind::Selection { game: id, .. } if *id == game => {
                        let _ = job.reply.send(Err(error.clone()));
                    }
                    _ => self.jobs.push(job),
                }
            }
            if self.active.as_deref() == Some(&game) {
                self.active = None;
                self.failed = Some(error);
            }
        }
    }
    fn place_one(&mut self, game: &str) -> Result<()> {
        let Some(mut download) = self.downloads.remove(game) else {
            return Ok(());
        };
        let Some(pending) = download.pending.take() else {
            return Ok(());
        };
        let hold = enter(&download.save_path, &download.handle)?;
        let handle = self.add(
            &pending.magnet,
            &download.save_path,
            pending.seed,
            pending.selective,
            &pending.trackers,
            Some(game),
            Some(&download.handle),
        )?;
        let found = std::mem::replace(&mut download.handle, handle);
        self.move_jobs(Some(found), &download.handle);
        download.hold = Some(hold);
        self.downloads.insert(game.to_string(), download);
        Ok(())
    }
    #[allow(clippy::too_many_arguments)]
    fn add(
        &mut self,
        magnet: &str,
        path: &str,
        seed: bool,
        selective: bool,
        trackers: &[String],
        game: Option<&str>,
        known: Option<&Handle>,
    ) -> Result<Rc<Handle>> {
        let params = Params::new(magnet, path, seed, selective)?;
        if let Some(known) = known {
            params.info(known)?;
        }
        let existing = params.trackers()?;
        for (tracker, tier) in
            validation::additional_trackers(&existing, trackers, &self.fallback_trackers)
        {
            params.append_tracker(&tracker, tier)?;
        }
        let handle = self.session_of(path).add(&params)?;
        let (handle, replaced) = self.replace_unowned_handle(handle, &params, path, game)?;
        // libtorrent may return an existing handle for the same info hash.
        // Metadata lookup must not remove or change the active download.
        for entry in &self.pool {
            if handle.same(&entry.handle)? {
                // Metadata jobs may borrow an owned handle, but two game IDs
                // cannot independently pause/cancel the same libtorrent torrent.
                if let Some(game) = game {
                    if self.downloads.iter().any(|(owner, download)| {
                        owner != game && Rc::ptr_eq(&download.handle, &entry.handle)
                    }) {
                        return Err("torrent_in_use".into());
                    }
                }
                for tracker in trackers {
                    if let Err(error) = entry.handle.add_tracker(tracker) {
                        log::warn!("Tracker: {error}");
                    }
                }
                let has_download = self
                    .downloads
                    .values()
                    .any(|d| Rc::ptr_eq(&d.handle, &entry.handle));
                if !seed && !has_download {
                    entry.handle.pause()?;
                    if entry.handle.status()?.metadata != 0 {
                        let (_, _, count) = entry.handle.info()?;
                        entry.handle.prioritize(&vec![
                            if selective {
                                0
                            } else {
                                DEFAULT_FILE_PRIORITY
                            };
                            count as usize
                        ])?;
                    }
                    entry.handle.download_mode(selective)?;
                    entry.handle.resume()?;
                }
                return Ok(entry.handle.clone());
            }
        }
        let handle = Rc::new(handle);
        self.pool.push(Pooled {
            handle: handle.clone(),
            delete_partfile: true,
            save_path: path.to_string(),
        });
        self.move_jobs(replaced, &handle);
        // the selection job resumes after it set the priorities; a pause in
        // between would cost the first connection
        if !(selective && known.is_some()) {
            handle.resume()?;
        }
        Ok(handle)
    }
    /// A game download whose torrent a metadata lookup still holds in
    /// another folder (the temp folder): remove that torrent and add it
    /// again, so the download is saved where the user asked.
    fn replace_unowned_handle(
        &mut self,
        handle: Handle,
        params: &Params,
        path: &str,
        game: Option<&str>,
    ) -> Result<(Handle, Option<Rc<Handle>>)> {
        if game.is_none() {
            return Ok((handle, None));
        }
        let Some(index) = self.unowned_entry_elsewhere(&handle, path)? else {
            return Ok((handle, None));
        };
        // Keep the pool entry when removing its torrent fails.
        self.session_of(&self.pool[index].save_path)
            .remove(&self.pool[index].handle, self.pool[index].delete_partfile)?;
        let stale = self.pool.remove(index);
        Ok((self.session_of(path).add(params)?, Some(stale.handle)))
    }
    /// Hands the metadata jobs that held the replaced torrent the new one.
    fn move_jobs(&mut self, stale: Option<Rc<Handle>>, handle: &Rc<Handle>) {
        let Some(stale) = stale else {
            return;
        };
        for job in &mut self.jobs {
            if Rc::ptr_eq(&job.handle, &stale) {
                job.handle = handle.clone();
            }
        }
    }
    fn unowned_entry_elsewhere(&self, handle: &Handle, path: &str) -> Result<Option<usize>> {
        for (index, entry) in self.pool.iter().enumerate() {
            if handle.same(&entry.handle)? {
                let owned = self
                    .downloads
                    .values()
                    .any(|d| Rc::ptr_eq(&d.handle, &entry.handle));
                return Ok((!owned && entry.save_path != path).then_some(index));
            }
        }
        Ok(None)
    }
    fn collect_handles(&mut self) {
        let (session, finder) = (&self.session, &self.finder);
        self.pool.retain(|entry| {
            if Rc::strong_count(&entry.handle) == 1 {
                let session = if entry.save_path == FINDER {
                    finder
                } else {
                    session
                };
                if let Err(e) = session.remove(&entry.handle, entry.delete_partfile) {
                    log::warn!("Torrent cleanup: {e}");
                }
                false
            } else {
                true
            }
        });
    }
    fn status(download: &Download) -> Result<Value> {
        let s = download.handle.status()?;
        let (name, size, _) = if s.metadata != 0 {
            download.handle.info()?
        } else {
            (String::new(), 0, 0)
        };
        let size = if s.wanted > 0 {
            s.wanted
        } else {
            download.selected_size.unwrap_or(size)
        };
        let done = if s.done >= 0 {
            s.done
        } else if size > 0 {
            (s.progress * size as f64) as i64
        } else {
            s.downloaded
        };
        let progress = if size > 0 {
            (done as f64 / size as f64).clamp(0.0, 1.0)
        } else {
            s.progress
        };
        Ok(
            json!({"folderName": name, "fileSize": size, "progress": progress,
            "downloadSpeed": s.download_rate, "uploadSpeed": s.upload_rate,
            "numPeers": s.peers, "numSeeds": s.seeds, "status": s.state, "bytesDownloaded": done}),
        )
    }
    fn dispatch(&mut self, request: Request) {
        let result = match request.method.as_str() {
            "status" if self.failed.is_some() => json!({"error": self.failed.take()}),
            "status" => self
                .active
                .as_ref()
                .and_then(|id| self.downloads.get(id))
                .and_then(|d| Self::status(d).ok())
                .unwrap_or(Value::Null),
            "seed_status" => Value::Array(
                self.downloads
                    .iter()
                    .filter_map(|(id, d)| {
                        let mut status = Self::status(d).ok()?;
                        if status["status"] != SEEDING_STATE {
                            return None;
                        }
                        status["gameId"] = json!(id);
                        Some(status)
                    })
                    .collect(),
            ),
            "torrent_files" => {
                self.files(request);
                return;
            }
            "action" => {
                self.action(request);
                return;
            }
            _ => {
                let _ = request.reply.send(Err("method_not_found".into()));
                return;
            }
        };
        let _ = request.reply.send(Ok(result));
    }
    fn files(&mut self, request: Request) {
        let validated = validation::magnet(&request.params["magnet"]);
        let (magnet, hash) = match validated {
            Ok(v) => v,
            Err(e) => {
                let _ = request.reply.send(Err(e));
                return;
            }
        };
        if let Some(cached) = self.cache.get(&hash) {
            if cached.created.elapsed() < METADATA_CACHE_TTL {
                let _ = request.reply.send(Ok(cached.value.clone()));
                return;
            }
        }
        let trackers = match validation::trackers(&request.params["trackers"]) {
            Ok(v) => v,
            Err(e) => {
                let _ = request.reply.send(Err(e));
                return;
            }
        };
        if self
            .jobs
            .iter()
            .filter(|j| matches!(j.kind, JobKind::Files { .. }))
            .count()
            >= MAX_METADATA_JOBS
        {
            self.waiting.push_back(Waiting {
                request,
                deadline: Instant::now() + METADATA_QUEUE_TIMEOUT,
            });
            return;
        }
        let timeout = validation::timeout(&request.params["timeout_ms"]);
        match self.add(&magnet, FINDER, true, false, &trackers, None, None) {
            Ok(handle) => self.jobs.push(Job {
                handle,
                kind: JobKind::Files { hash },
                deadline: Instant::now() + Duration::from_millis(timeout),
                reply: request.reply,
            }),
            Err(e) => {
                let _ = request.reply.send(Err(e));
            }
        }
    }
    fn cancel_jobs(&mut self, game: &str) {
        let jobs = std::mem::take(&mut self.jobs);
        for job in jobs {
            if matches!(&job.kind, JobKind::Selection { game: id, .. } if id == game) {
                let _ = job.reply.send(Err("torrent_cancelled".into()));
            } else {
                self.jobs.push(job);
            }
        }
    }
    fn action(&mut self, request: Request) {
        let action = request.params["action"].as_str().unwrap_or_default();
        let game = request.params["game_id"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        if [
            "start",
            "pause",
            "cancel",
            "resume_seeding",
            "pause_seeding",
        ]
        .contains(&action)
            && game.is_empty()
        {
            let _ = request.reply.send(Err("invalid_game_id".into()));
            return;
        }
        if action == "start" || action == "resume_seeding" {
            let seed = action == "resume_seeding";
            self.start(request, game, seed);
            return;
        }
        let result = (|| -> Result<()> {
            match action {
                "pause" | "cancel" | "pause_seeding" => {
                    self.cancel_jobs(&game);
                    if let Some(d) = self.downloads.get_mut(&game) {
                        Self::stop(&self.session, d)?;
                    }
                    // one that waits for its name would start when the name comes
                    let waits = |d: &Download| d.pending.is_some();
                    if action != "pause" || self.downloads.get(&game).is_some_and(waits) {
                        self.downloads.remove(&game);
                    }
                    if action != "pause_seeding" && self.active.as_deref() == Some(&game) {
                        self.active = None;
                    }
                }
                "set_download_limit" => {
                    self.limit =
                        validation::integer(&request.params["max_download_speed_bytes_per_second"])
                            .unwrap_or(0)
                            .clamp(0, i32::MAX as i64) as i32;
                    self.session.limit(self.limit)?;
                }
                "set_network_interface" => {
                    let (listen, outgoing) =
                        validation::binding(&request.params["interface"], self.port);
                    // Preserve the Python endpoint's best-effort behavior.
                    if let Err(e) = self.session.bind(&listen, &outgoing) {
                        log::warn!("Torrent interface: {e}");
                    }
                    // the finder too: no packet may leave through another adapter
                    let (listen, outgoing) = validation::binding(&request.params["interface"], 0);
                    if let Err(e) = self.finder.bind(&listen, &outgoing) {
                        log::warn!("Torrent interface: {e}");
                    }
                }
                _ => return Err("invalid_action".into()),
            }
            Ok(())
        })();
        let _ = request.reply.send(result.map(|_| Value::Null));
    }
    fn start(&mut self, request: Request, game: String, seed: bool) {
        let result = (|| -> Result<Option<Job>> {
            let magnet = request.params["url"].as_str().ok_or("invalid_url")?;
            if !magnet.starts_with("magnet") {
                return Err("invalid_url".into());
            }
            let path = request.params["save_path"]
                .as_str()
                .ok_or("invalid_save_path")?;
            let indices = if seed {
                None
            } else {
                validation::indices(&request.params["file_indices"])?
            };
            let trackers = validation::trackers(&request.params["trackers"])?;
            self.cancel_jobs(&game);
            // Resume in place (keeping peers and state) unless the folder or
            // the file selection changed; then add the torrent again.
            if let Some(existing) = self.downloads.get_mut(&game) {
                if existing.save_path == path
                    && selection_is_applied(&existing.handle, indices.as_deref())?
                {
                    if existing.pending.is_none() && existing.hold.is_none() {
                        existing.hold = Some(enter(path, &existing.handle)?);
                    }
                    existing.handle.resume()?;
                    for tracker in &trackers {
                        if let Err(e) = existing.handle.add_tracker(tracker) {
                            log::warn!("Tracker: {e}");
                        }
                    }
                    if !seed {
                        self.active = Some(game.clone());
                    }
                    return Ok(None);
                }
            }
            if let Some(old) = self.downloads.get_mut(&game) {
                Self::stop(&self.session, old)?;
            }
            if let Some(old) = self.downloads.remove(&game) {
                for entry in &mut self.pool {
                    if Rc::ptr_eq(&old.handle, &entry.handle) {
                        entry.delete_partfile = false;
                    }
                }
                drop(old);
                self.collect_handles();
            }
            self.session.limit(self.limit)?;
            let handle = self.add(magnet, FINDER, true, false, &trackers, Some(&game), None)?;
            self.downloads.insert(
                game.clone(),
                Download {
                    handle: handle.clone(),
                    selected_size: None,
                    save_path: path.to_string(),
                    pending: Some(Pending {
                        magnet: magnet.to_string(),
                        seed,
                        selective: indices.is_some(),
                        trackers,
                    }),
                    hold: None,
                },
            );
            if let Some(indices) = indices {
                // Reply is installed below after the fallible preparation completes.
                let (placeholder, _) = oneshot::channel();
                Ok(Some(Job {
                    handle,
                    kind: JobKind::Selection {
                        game: game.clone(),
                        indices,
                        priorities: None,
                        activate: !seed,
                    },
                    deadline: Instant::now()
                        + Duration::from_millis(validation::timeout(
                            &request.params["metadata_timeout_ms"],
                        )),
                    reply: placeholder,
                }))
            } else {
                if !seed {
                    self.active = Some(game.clone());
                }
                Ok(None)
            }
        })();
        match result {
            Ok(Some(mut job)) => {
                job.reply = request.reply;
                self.jobs.push(job);
            }
            Ok(None) => {
                let _ = request.reply.send(Ok(Value::Null));
            }
            Err(e) => {
                let _ = request.reply.send(Err(e));
            }
        }
    }
    fn poll_job(&mut self, job: &mut Job) -> Result<Option<Value>> {
        if job.handle.status()?.metadata == 0 {
            if Instant::now() >= job.deadline {
                return Err("metadata_timeout".into());
            }
            return Ok(None);
        }
        match &mut job.kind {
            JobKind::Files { hash } => {
                let (name, size, count) = job.handle.info()?;
                if count > MAX_TORRENT_FILES {
                    return Err("too_many_files".into());
                }
                let mut files = Vec::with_capacity(count as usize);
                for index in 0..count {
                    let (path, length) = job.handle.file(index)?;
                    files.push(json!({"index": index, "path": path, "length": length}));
                }
                let value =
                    json!({"infoHash": hash, "name": name, "totalSize": size, "files": files});
                if self.cache.len() >= MAX_METADATA_CACHE_ENTRIES {
                    if let Some(oldest) = self
                        .cache
                        .iter()
                        .min_by_key(|(_, c)| c.created)
                        .map(|(k, _)| k.clone())
                    {
                        self.cache.remove(&oldest);
                    }
                }
                self.cache.insert(
                    hash.clone(),
                    Cached {
                        value: value.clone(),
                        created: Instant::now(),
                    },
                );
                Ok(Some(value))
            }
            JobKind::Selection {
                game,
                indices,
                priorities,
                activate,
            } => {
                if (self.downloads.get(game)).is_some_and(|d| d.pending.is_some()) {
                    return Ok(None);
                }
                if priorities.is_none() {
                    let (_, _, count) = job.handle.info()?;
                    let values = selection_priorities(indices, count)?;
                    let mut selected_size = 0;
                    for index in indices.iter() {
                        selected_size += job.handle.file(*index as i32)?.1;
                    }
                    job.handle.pause()?;
                    job.handle.prioritize(&values)?;
                    if let Some(d) = self.downloads.get_mut(game) {
                        d.selected_size = Some(selected_size);
                    }
                    *priorities = Some(values);
                    job.deadline = Instant::now() + PRIORITY_APPLY_TIMEOUT;
                }
                if !job.handle.priorities_match(priorities.as_ref().unwrap())?
                    && Instant::now() < job.deadline
                {
                    return Ok(None);
                }
                job.handle.resume()?;
                if *activate {
                    self.active = Some(game.clone());
                }
                Ok(Some(Value::Null))
            }
        }
    }
    fn poll(&mut self) {
        self.place();
        let jobs = std::mem::take(&mut self.jobs);
        for mut job in jobs {
            match self.poll_job(&mut job) {
                Ok(None) => self.jobs.push(job),
                Ok(Some(value)) => {
                    let _ = job.reply.send(Ok(value));
                }
                Err(error) => {
                    if let JobKind::Selection { game, .. } = &job.kind {
                        if let Some(download) = self.downloads.get_mut(game) {
                            // a download that still has a file open keeps its hold
                            match Self::stop(&self.session, download) {
                                Ok(()) => drop(self.downloads.remove(game)),
                                Err(stop) => log::error!("Torrent of {game} not stopped: {stop}"),
                            }
                        }
                    }
                    let _ = job.reply.send(Err(error));
                }
            }
        }
        let waiting = std::mem::take(&mut self.waiting);
        for w in waiting {
            if Instant::now() >= w.deadline {
                let _ = w.request.reply.send(Err("metadata_busy".into()));
            } else if self
                .jobs
                .iter()
                .filter(|j| matches!(j.kind, JobKind::Files { .. }))
                .count()
                < MAX_METADATA_JOBS
            {
                self.files(w.request);
            } else {
                self.waiting.push_back(w);
            }
        }
        self.collect_handles();
    }
}

pub mod rewrite_api;
