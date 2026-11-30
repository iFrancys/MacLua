//! Async multi-game download queue with real-time SSE broadcast, MB/s speed,
//! ETA tracking, cooperative cancellation, and SQLite history persistence.

use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;
use serde::Serialize;
use serde_json::{json, Value};
use tokio::sync::broadcast;

use crate::engine::install;
use crate::storage::db::Database;
use crate::util::paths::MacLuaPaths;

#[derive(Debug, Clone, Serialize)]
pub struct QueueItem {
    pub appid: u32,
    pub name: String,
    pub status: String,
    pub bytes: u64,
    pub total_bytes: u64,
    pub mb: f64,
    pub total_mb: f64,
    pub fraction: f64,
    pub speed_mbps: f64,
    pub eta_sec: u64,
    pub enqueued_at: i64,
    pub error: Option<String>,
}

struct QueueInner {
    active: Option<QueueItem>,
    active_cancel: Option<Arc<AtomicBool>>,
    queued: VecDeque<QueueItem>,
    cancel_requested: HashSet<u32>,
    worker_running: bool,
}

pub struct DownloadQueue {
    inner: Mutex<QueueInner>,
    db: Arc<Mutex<Database>>,
    paths: MacLuaPaths,
    http_client: reqwest::Client,
    tx: broadcast::Sender<Value>,
}

fn unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

impl DownloadQueue {
    pub fn new(
        db: Arc<Mutex<Database>>,
        paths: MacLuaPaths,
        http_client: reqwest::Client,
    ) -> Arc<Self> {
        let (tx, _) = broadcast::channel(64);
        Arc::new(Self {
            inner: Mutex::new(QueueInner {
                active: None,
                active_cancel: None,
                queued: VecDeque::new(),
                cancel_requested: HashSet::new(),
                worker_running: false,
            }),
            db,
            paths,
            http_client,
            tx,
        })
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.tx.subscribe()
    }

    pub fn get_status(&self) -> Value {
        let (active, queued) = {
            let guard = self.inner.lock();
            (
                guard.active.clone(),
                guard.queued.iter().cloned().collect::<Vec<_>>(),
            )
        };
        let history = self
            .db
            .lock()
            .list_queue_history(10)
            .unwrap_or_default();
        json!({
            "active": active,
            "current": active,
            "queued": queued,
            "queue": queued,
            "history": history,
        })
    }

    fn emit_update(&self) {
        let _ = self.tx.send(self.get_status());
    }

    pub fn enqueue(self: &Arc<Self>, appid: u32, name: Option<String>) -> bool {
        let should_spawn = {
            let mut guard = self.inner.lock();
            if guard.queued.iter().any(|i| i.appid == appid)
                || guard.active.as_ref().is_some_and(|a| a.appid == appid)
            {
                return false;
            }
            guard.cancel_requested.remove(&appid);
            guard.queued.push_back(QueueItem {
                appid,
                name: name.unwrap_or_else(|| format!("Game {appid}")),
                status: "queued".into(),
                bytes: 0,
                total_bytes: 0,
                mb: 0.0,
                total_mb: 0.0,
                fraction: 0.0,
                speed_mbps: 0.0,
                eta_sec: 0,
                enqueued_at: unix_secs(),
                error: None,
            });
            if !guard.worker_running {
                guard.worker_running = true;
                true
            } else {
                false
            }
        };

        self.emit_update();

        if should_spawn {
            let q = Arc::clone(self);
            tokio::spawn(async move {
                q.worker_loop().await;
            });
        }
        true
    }

    pub fn cancel(&self, appid: u32) -> bool {
        {
            let mut guard = self.inner.lock();
            guard.cancel_requested.insert(appid);
            guard.queued.retain(|i| i.appid != appid);
            if let Some(ref mut active) = guard.active {
                if active.appid == appid {
                    active.status = "cancelled".into();
                    if let Some(ref flag) = guard.active_cancel {
                        flag.store(true, Ordering::Relaxed);
                    }
                }
            }
        }
        self.emit_update();
        true
    }

    async fn worker_loop(self: Arc<Self>) {
        loop {
            let next_job = {
                let mut guard = self.inner.lock();
                if let Some(mut item) = guard.queued.pop_front() {
                    item.status = "downloading".into();
                    let cancel = Arc::new(AtomicBool::new(false));
                    if guard.cancel_requested.contains(&item.appid) {
                        cancel.store(true, Ordering::Relaxed);
                    }
                    guard.active = Some(item.clone());
                    guard.active_cancel = Some(Arc::clone(&cancel));
                    Some((item, cancel))
                } else {
                    guard.active = None;
                    guard.active_cancel = None;
                    guard.worker_running = false;
                    None
                }
            };

            let Some((item, cancel)) = next_job else {
                self.emit_update();
                break;
            };

            self.emit_update();
            self.execute_job(item, cancel).await;
        }
    }

    async fn execute_job(self: &Arc<Self>, item: QueueItem, cancel: Arc<AtomicBool>) {
        let appid = item.appid;
        let name = item.name.clone();
        let bytes_done = Arc::new(AtomicU64::new(0));
        let total_bytes = Arc::new(AtomicU64::new(0));
        let last_sample = Arc::new(Mutex::new((Instant::now(), 0u64)));

        let q_total = Arc::clone(self);
        let tb_ref = Arc::clone(&total_bytes);
        let total_hook = Arc::new(move |tot: u64| {
            tb_ref.store(tot, Ordering::Relaxed);
            {
                let mut g = q_total.inner.lock();
                if let Some(ref mut a) = g.active {
                    a.total_bytes = tot;
                    a.total_mb = ((tot as f64) / (1024.0 * 1024.0) * 10.0).round() / 10.0;
                }
            }
            q_total.emit_update();
        });

        let q_prog = Arc::clone(self);
        let bd_ref = Arc::clone(&bytes_done);
        let tb_ref2 = Arc::clone(&total_bytes);
        let sample_ref = Arc::clone(&last_sample);
        let progress_cb = Arc::new(move |delta: u64| {
            let cur = bd_ref.fetch_add(delta, Ordering::Relaxed) + delta;
            let now = Instant::now();
            let mut sample = sample_ref.lock();
            let dt = now.duration_since(sample.0).as_secs_f64();
            if dt >= 0.5 {
                let db = cur.saturating_sub(sample.1);
                let speed = (db as f64 / (1024.0 * 1024.0)) / dt;
                let tot = tb_ref2.load(Ordering::Relaxed);
                let frac = if tot > 0 {
                    (cur as f64 / tot as f64).min(1.0)
                } else {
                    0.0
                };
                let eta = if tot > cur && speed > 0.01 {
                    (((tot - cur) as f64 / (1024.0 * 1024.0)) / speed) as u64
                } else {
                    0
                };
                sample.0 = now;
                sample.1 = cur;
                drop(sample);

                {
                    let mut g = q_prog.inner.lock();
                    if let Some(ref mut a) = g.active {
                        a.bytes = cur;
                        a.mb = ((cur as f64) / (1024.0 * 1024.0) * 10.0).round() / 10.0;
                        a.fraction = frac;
                        a.speed_mbps = (speed * 100.0).round() / 100.0;
                        a.eta_sec = eta;
                    }
                }
                q_prog.emit_update();
            }
        });

        let result = install::fetch_app(
            &self.http_client,
            appid,
            &self.paths,
            8,
            false,
            Some(Arc::clone(&cancel)),
            Some(progress_cb),
            Some(total_hook),
        )
        .await;

        let (status, err_msg, final_bytes) = match result {
            Ok(rep) => ("completed", None, rep.bytes),
            Err(install::InstallError::Fetch(crate::engine::fetch::FetchError::Cancelled)) => {
                ("cancelled", None, bytes_done.load(Ordering::Relaxed))
            }
            Err(e) => ("failed", Some(e.to_string()), bytes_done.load(Ordering::Relaxed)),
        };

        let _ = self
            .db
            .lock()
            .record_queue_history(appid, &name, status, final_bytes, err_msg.as_deref());

        {
            let mut g = self.inner.lock();
            g.cancel_requested.remove(&appid);
            g.active = None;
            g.active_cancel = None;
        }
        self.emit_update();
    }
}
