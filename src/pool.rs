//! Open `scruple-pool-v1` JSON-over-WebSocket pooled mining protocol and continuous pool miner.
//!
//! Designed so any `scruple` CLI user, `scruple-gui` wallet, or community pool implementation can
//! interoperate over plain `ws://` or TLS `wss://` without proprietary extensions.

use std::collections::HashSet;
use std::io::ErrorKind;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Error as WsError, Message};

use crate::codec::Decoder;
use crate::crypto::{parse_address, Hash32};
use crate::pow::{
    effective_share_target, hash_difficulty_approx, PoolShareHit, RandomXMiner, RandomXMode, U256,
};
use crate::types::BlockHeader;

/// Wire protocol version identifier exchanged in `Hello` / `Welcome`.
pub const PROTOCOL_VERSION: &str = "scruple-pool-v1";

/// Client-to-pool JSON-over-WebSocket message.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PoolClientMsg {
    Hello {
        protocol: String,
        address: String,
        worker: String,
        agent: String,
        reported_hps: u64,
    },
    Submit {
        req_id: u64,
        job_id: String,
        nonce: u64,
        hash_hex: String,
        reported_hps: u64,
    },
    Ping {
        ts: u64,
        reported_hps: u64,
    },
}

/// Pool-to-client JSON-over-WebSocket message.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PoolServerMsg {
    Welcome {
        protocol: String,
        pool_name: String,
        network: String,
        fee_bps: u16,
        maturity: u64,
        min_payout_grains: u64,
        worker_id: String,
        share_difficulty: u64,
    },
    Job {
        job_id: String,
        height: u64,
        header_hex: String,
        seed_hash: String,
        network_target_bits: u32,
        share_target_hex: String,
        share_difficulty: u64,
        nonce_start: u64,
        nonce_end: u64,
        clean_jobs: bool,
    },
    ShareAck {
        req_id: u64,
        accepted: bool,
        block_found: bool,
        share_difficulty: u64,
        pending_grains: u64,
        paid_grains: u64,
        accepted_shares: u64,
        rejected_shares: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    Pong {
        ts: u64,
        pool_hps: u64,
        workers: usize,
        pending_grains: u64,
    },
    Error {
        code: String,
        message: String,
    },
}

/// Live UI/logging telemetry snapshot exposed by a running pool miner session.
#[derive(Debug, Clone, Default)]
pub struct PoolStatusSnapshot {
    pub connected: bool,
    pub pool_name: String,
    pub pool_url: String,
    pub network: String,
    pub fee_bps: u16,
    pub share_difficulty: u64,
    pub accepted_shares: u64,
    pub rejected_shares: u64,
    pub blocks_found: u64,
    pub pending_grains: u64,
    pub paid_grains: u64,
    pub pool_hps: u64,
    pub pool_workers: usize,
    pub height: u64,
    pub best_difficulty: u64,
    pub last_error: Option<String>,
}

/// Thread-safe telemetry handle updated by [`run_pool_miner_with_telemetry`].
#[derive(Debug, Default)]
pub struct PoolLiveTelemetry {
    pub initializing_dataset: AtomicBool,
    pub using_large_pages: AtomicBool,
    pub hashrate: AtomicU64,
    pub total_hashes: AtomicU64,
    pub best_difficulty: Arc<AtomicU64>,
    state: Mutex<PoolStatusSnapshot>,
}

impl PoolLiveTelemetry {
    pub fn new(pool_url: impl Into<String>) -> Self {
        Self {
            initializing_dataset: AtomicBool::new(false),
            using_large_pages: AtomicBool::new(false),
            hashrate: AtomicU64::new(0),
            total_hashes: AtomicU64::new(0),
            best_difficulty: Arc::new(AtomicU64::new(0)),
            state: Mutex::new(PoolStatusSnapshot {
                pool_url: pool_url.into(),
                ..PoolStatusSnapshot::default()
            }),
        }
    }

    pub fn snapshot(&self) -> PoolStatusSnapshot {
        let mut s = self.state.lock().unwrap().clone();
        s.best_difficulty = self.best_difficulty.load(Ordering::Relaxed);
        s
    }

    fn update<F: FnOnce(&mut PoolStatusSnapshot)>(&self, f: F) {
        let mut guard = self.state.lock().unwrap();
        f(&mut guard);
    }
}

/// Configuration for connecting to a `scruple-pool-v1` server (`ws://` or `wss://`).
#[derive(Debug, Clone)]
pub struct PoolMineConfig {
    pub pool_url: String,
    pub reward_address: String,
    pub worker_name: String,
    pub threads: usize,
    pub full_mem: bool,
    pub reconnect_delay: Duration,
}

impl PoolMineConfig {
    pub fn new(
        pool_url: impl Into<String>,
        reward_address: impl Into<String>,
        worker_name: impl Into<String>,
        threads: usize,
        full_mem: bool,
    ) -> Self {
        Self {
            pool_url: pool_url.into(),
            reward_address: reward_address.into(),
            worker_name: worker_name.into(),
            threads: threads.max(1),
            full_mem,
            reconnect_delay: Duration::from_secs(2),
        }
    }
}

/// Summary statistics returned when a pooled miner session stops cleanly.
#[derive(Debug, Clone, Default)]
pub struct PoolMineStats {
    pub total_hashes: u64,
    pub accepted_shares: u64,
    pub rejected_shares: u64,
    pub blocks_found: u64,
}

#[derive(Debug, Clone)]
struct WorkerJob {
    job_id: String,
    header_hex: String,
    header: BlockHeader,
    seed: Hash32,
    share_target: U256,
    nonce_start: u64,
    nonce_end: u64,
    cancel: Arc<AtomicBool>,
}

#[derive(Debug, Clone)]
struct WorkerShareEvent {
    job_id: String,
    hit: PoolShareHit,
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn install_rustls_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// Normalize a user-supplied pool URL, validating `ws://` or `wss://` scheme.
pub fn validate_pool_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("pool URL cannot be empty".into());
    }
    if !(trimmed.starts_with("ws://") || trimmed.starts_with("wss://")) {
        return Err(format!(
            "unsupported pool URL scheme in {trimmed:?}: expected ws:// or wss://"
        ));
    }
    Ok(trimmed.to_string())
}

fn decode_hex_array<const N: usize>(hex_str: &str, label: &str) -> Result<[u8; N], String> {
    let raw = hex::decode(hex_str.trim()).map_err(|e| format!("invalid {label} hex: {e}"))?;
    raw.try_into()
        .map_err(|_| format!("{label} must be exactly {N} bytes"))
}

fn parse_job(msg: &PoolServerMsg) -> Result<WorkerJob, String> {
    match msg {
        PoolServerMsg::Job {
            job_id,
            height: _,
            header_hex,
            seed_hash,
            network_target_bits,
            share_target_hex,
            share_difficulty,
            nonce_start,
            nonce_end,
            ..
        } => {
            if job_id.trim().is_empty() {
                return Err("job_id cannot be empty".into());
            }
            if *nonce_start > *nonce_end {
                return Err(format!("invalid nonce range {nonce_start}..={nonce_end}"));
            }
            let hdr_bytes =
                decode_hex_array::<{ BlockHeader::BYTE_LEN }>(header_hex, "header_hex")?;
            let mut dec = Decoder::new(&hdr_bytes);
            let header = BlockHeader::decode(&mut dec)
                .map_err(|e| format!("invalid job header bytes: {e}"))?;
            let seed = decode_hex_array::<32>(seed_hash, "seed_hash")?;

            let floor_target = effective_share_target(*share_difficulty, *network_target_bits)
                .map_err(|e| e.to_string())?;
            let parsed_target = if share_target_hex.trim().is_empty() {
                floor_target
            } else {
                let raw_t = decode_hex_array::<32>(share_target_hex, "share_target_hex")?;
                // Never ask the miner for a target harder than the block target itself.
                let net_target =
                    crate::pow::bits_to_target(*network_target_bits).map_err(|e| e.to_string())?;
                U256::from_be_bytes(&raw_t).max(net_target)
            };

            Ok(WorkerJob {
                job_id: job_id.clone(),
                header_hex: header_hex.clone(),
                header,
                seed,
                share_target: parsed_target,
                nonce_start: *nonce_start,
                nonce_end: *nonce_end,
                cancel: Arc::new(AtomicBool::new(false)),
            })
        }
        _ => Err("expected Job message".into()),
    }
}

fn set_ws_read_timeout(
    ws: &mut tungstenite::WebSocket<MaybeTlsStream<std::net::TcpStream>>,
    timeout: Option<Duration>,
) {
    match ws.get_mut() {
        MaybeTlsStream::Plain(tcp) => {
            let _ = tcp.set_read_timeout(timeout);
        }
        MaybeTlsStream::Rustls(tls_stream) => {
            let _ = tls_stream.get_ref().set_read_timeout(timeout);
        }
        _ => {}
    }
}

fn is_would_block_ws(err: &WsError) -> bool {
    match err {
        WsError::Io(ioe) => matches!(
            ioe.kind(),
            ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
        ),
        _ => false,
    }
}

/// Run a continuous headless RandomX pool miner against a `scruple-pool-v1` endpoint.
pub fn run_pool_miner(
    config: &PoolMineConfig,
    stop: Arc<AtomicBool>,
) -> Result<PoolMineStats, String> {
    let tel = Arc::new(PoolLiveTelemetry::new(config.pool_url.clone()));
    run_pool_miner_with_telemetry(config, stop, tel)
}

/// Run a continuous RandomX pool miner while streaming live metrics into `telemetry`.
///
/// A dedicated worker-owner thread holds a single [`RandomXMiner`] instance across all jobs and
/// reconnects so the 256 MB RandomX cache (or 2 GB Full-Memory dataset) is only rebuilt when the
/// 2,048-block RandomX epoch seed rotates.
pub fn run_pool_miner_with_telemetry(
    config: &PoolMineConfig,
    stop: Arc<AtomicBool>,
    telemetry: Arc<PoolLiveTelemetry>,
) -> Result<PoolMineStats, String> {
    install_rustls_provider();
    let pool_url = validate_pool_url(&config.pool_url)?;
    parse_address(&config.reward_address)?;

    let threads = config.threads.clamp(1, 64);
    let mode = if config.full_mem {
        RandomXMode::FullMemory
    } else {
        RandomXMode::Light
    };
    let mode_label = if config.full_mem {
        "Full-Memory 2 GB"
    } else {
        "Light 256 MB"
    };
    let worker_name = if config.worker_name.trim().is_empty() {
        "default".to_string()
    } else {
        config.worker_name.trim().to_string()
    };

    eprintln!(
        "[pool-miner] starting -> url={} addr={} worker={} threads={} mode={mode_label}",
        pool_url, config.reward_address, worker_name, threads
    );

    let hash_counter = Arc::new(AtomicU64::new(0));
    let miner_done = Arc::new(AtomicBool::new(false));
    let live_share_diff = Arc::new(AtomicU64::new(0));
    let (job_tx, job_rx) = mpsc::channel::<WorkerJob>();
    let (share_tx, share_rx) = mpsc::channel::<WorkerShareEvent>();
    let active_job_cancel: Arc<Mutex<Option<Arc<AtomicBool>>>> = Arc::new(Mutex::new(None));

    // Persistent RandomX worker owner thread: reuses its 256 MB cache / 2 GB dataset across jobs!
    let worker_thread = {
        let stop_w = Arc::clone(&stop);
        let done_w = Arc::clone(&miner_done);
        let hc_w = Arc::clone(&hash_counter);
        let tel_w = Arc::clone(&telemetry);
        let best_w = Arc::clone(&telemetry.best_difficulty);
        let live_diff_w = Arc::clone(&live_share_diff);
        let share_out = share_tx;
        thread::spawn(move || {
            let mut rx_miner = RandomXMiner::new(mode);
            let mut last_seed: Option<Hash32> = None;
            while !stop_w.load(Ordering::Relaxed) && !done_w.load(Ordering::Relaxed) {
                let first_job = match job_rx.recv_timeout(Duration::from_millis(200)) {
                    Ok(j) => j,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                };
                // If multiple jobs queued while preparing, skip straight to the newest one.
                let mut job = first_job;
                while let Ok(newer) = job_rx.try_recv() {
                    job.cancel.store(true, Ordering::SeqCst);
                    job = newer;
                }
                if job.cancel.load(Ordering::Acquire) || stop_w.load(Ordering::Relaxed) {
                    continue;
                }

                if last_seed != Some(job.seed) {
                    if mode == RandomXMode::FullMemory {
                        tel_w.initializing_dataset.store(true, Ordering::Relaxed);
                        eprintln!(
                            "[pool-miner] initializing RandomX dataset (~2 GB) for seed {}..",
                            hex::encode(&job.seed[..6])
                        );
                    }
                    if let Err(e) = rx_miner.ensure_seed(job.seed) {
                        tel_w.initializing_dataset.store(false, Ordering::Relaxed);
                        tel_w.update(|s| s.last_error = Some(format!("RandomX init failed: {e}")));
                        eprintln!("[pool-miner] RandomX init failed: {e}");
                        thread::sleep(Duration::from_secs(1));
                        continue;
                    }
                    tel_w.initializing_dataset.store(false, Ordering::Relaxed);
                    tel_w
                        .using_large_pages
                        .store(rx_miner.using_large_pages(), Ordering::Relaxed);
                    last_seed = Some(job.seed);
                }

                let (raw_tx, raw_rx) = mpsc::channel::<PoolShareHit>();
                let job_id_fwd = job.job_id.clone();
                let fwd_out = share_out.clone();
                let fwd_handle = thread::spawn(move || {
                    while let Ok(hit) = raw_rx.recv() {
                        let _ = fwd_out.send(WorkerShareEvent {
                            job_id: job_id_fwd.clone(),
                            hit,
                        });
                    }
                });

                let mine_res = rx_miner.mine_pool_range_dynamic(
                    job.seed,
                    job.header,
                    job.nonce_start,
                    job.nonce_end,
                    job.share_target,
                    threads,
                    Arc::clone(&job.cancel),
                    Arc::clone(&hc_w),
                    Some(Arc::clone(&best_w)),
                    Some(Arc::clone(&live_diff_w)),
                    raw_tx,
                );
                let _ = fwd_handle.join();
                if let Err(e) = mine_res {
                    tel_w.update(|s| s.last_error = Some(format!("RandomX hash error: {e}")));
                    eprintln!("[pool-miner] RandomX error: {e}");
                    thread::sleep(Duration::from_millis(500));
                }
            }
            tel_w.initializing_dataset.store(false, Ordering::Relaxed);
        })
    };

    // Hashrate sampler thread (1s cadence) shared across WS reconnects.
    let sampler_thread = {
        let stop_s = Arc::clone(&stop);
        let done_s = Arc::clone(&miner_done);
        let hc_s = Arc::clone(&hash_counter);
        let tel_s = Arc::clone(&telemetry);
        thread::spawn(move || {
            let mut last_hashes = 0u64;
            let mut last_tick = Instant::now();
            let mut last_log = Instant::now();
            while !stop_s.load(Ordering::Relaxed) && !done_s.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(250));
                let elapsed = last_tick.elapsed();
                if elapsed >= Duration::from_secs(1) {
                    let now_h = hc_s.load(Ordering::Relaxed);
                    let delta = now_h.saturating_sub(last_hashes);
                    let hps = (delta as f64 / elapsed.as_secs_f64()) as u64;
                    tel_s.hashrate.store(hps, Ordering::Relaxed);
                    tel_s.total_hashes.store(now_h, Ordering::Relaxed);
                    last_hashes = now_h;
                    last_tick = Instant::now();

                    if last_log.elapsed() >= Duration::from_secs(10) {
                        last_log = Instant::now();
                        let snap = tel_s.snapshot();
                        if !tel_s.initializing_dataset.load(Ordering::Relaxed) {
                            eprintln!(
                                "[pool-miner] conn={} h={} hashrate={} H/s accepted={} rejected={} blocks={} pending={} gr",
                                snap.connected,
                                snap.height,
                                hps,
                                snap.accepted_shares,
                                snap.rejected_shares,
                                snap.blocks_found,
                                snap.pending_grains
                            );
                        }
                    }
                }
            }
            tel_s.hashrate.store(0, Ordering::Relaxed);
        })
    };

    let mut req_id: u64 = 1;
    let mut backoff = config.reconnect_delay.max(Duration::from_millis(500));

    while !stop.load(Ordering::Relaxed) {
        telemetry.update(|s| {
            s.connected = false;
        });

        let (mut ws, _resp) = match tungstenite::connect(pool_url.as_str()) {
            Ok(pair) => pair,
            Err(e) => {
                let msg = format!("connect to {pool_url} failed: {e}");
                telemetry.update(|s| s.last_error = Some(msg.clone()));
                eprintln!("[pool-miner] {msg}; retrying in {}s...", backoff.as_secs());
                let slept = Instant::now();
                while !stop.load(Ordering::Relaxed) && slept.elapsed() < backoff {
                    thread::sleep(Duration::from_millis(100));
                }
                backoff = (backoff * 2).min(Duration::from_secs(15));
                continue;
            }
        };

        backoff = config.reconnect_delay.max(Duration::from_millis(500));
        set_ws_read_timeout(&mut ws, Some(Duration::from_millis(25)));

        let hello = PoolClientMsg::Hello {
            protocol: PROTOCOL_VERSION.to_string(),
            address: config.reward_address.clone(),
            worker: worker_name.clone(),
            agent: format!("scruple/{}", env!("CARGO_PKG_VERSION")),
            reported_hps: telemetry.hashrate.load(Ordering::Relaxed),
        };
        if let Err(e) = ws.send(Message::Text(serde_json::to_string(&hello).unwrap().into())) {
            telemetry.update(|s| s.last_error = Some(format!("WS Hello send failed: {e}")));
            continue;
        }

        let connected_at = Instant::now();
        let mut sent_initial_ping = false;
        let mut last_ping = Instant::now();
        let mut active_job_ids: HashSet<String> = HashSet::new();
        let mut current_mining_key: Option<(String, Hash32, u64, u64)> = None;
        let mut current_target_bits: u32 = 0;

        'session: while !stop.load(Ordering::Relaxed) {
            // 1. Read incoming server frames first (non-blocking 25ms) so Job cancellations and
            //    VarDiff updates take effect before flushing queued shares.
            for _ in 0..32 {
                match ws.read() {
                    Ok(Message::Text(txt)) => match serde_json::from_str::<PoolServerMsg>(&txt) {
                        Ok(PoolServerMsg::Welcome {
                            protocol,
                            pool_name,
                            network,
                            fee_bps,
                            maturity: _,
                            min_payout_grains: _,
                            worker_id,
                            share_difficulty,
                        }) => {
                            live_share_diff.store(share_difficulty.max(1), Ordering::Relaxed);
                            eprintln!(
                                "[pool-miner] connected to {pool_name} ({network}, {protocol}) worker_id={worker_id} fee={fee_bps}bps share_diff={share_difficulty}"
                            );
                            telemetry.update(|s| {
                                s.connected = true;
                                s.pool_name = pool_name;
                                s.network = network;
                                s.fee_bps = fee_bps;
                                s.share_difficulty = share_difficulty;
                                s.last_error = None;
                            });
                        }
                        Ok(msg @ PoolServerMsg::Job { .. }) => {
                            let clean = matches!(
                                msg,
                                PoolServerMsg::Job {
                                    clean_jobs: true,
                                    ..
                                }
                            );
                            match parse_job(&msg) {
                                Ok(job) => {
                                    if let PoolServerMsg::Job {
                                        height,
                                        share_difficulty,
                                        network_target_bits,
                                        ..
                                    } = &msg
                                    {
                                        live_share_diff
                                            .store((*share_difficulty).max(1), Ordering::Relaxed);
                                        current_target_bits = *network_target_bits;
                                        telemetry.update(|s| {
                                            s.height = *height;
                                            s.share_difficulty = *share_difficulty;
                                            s.last_error = None;
                                        });
                                    }
                                    if clean {
                                        active_job_ids.clear();
                                        current_mining_key = None;
                                    }
                                    active_job_ids.insert(job.job_id.clone());

                                    let key = (
                                        job.header_hex.clone(),
                                        job.seed,
                                        job.nonce_start,
                                        job.nonce_end,
                                    );
                                    if current_mining_key.as_ref() != Some(&key) {
                                        current_mining_key = Some(key);
                                        let mut guard = active_job_cancel.lock().unwrap();
                                        if let Some(prev) = guard.take() {
                                            prev.store(true, Ordering::SeqCst);
                                        }
                                        *guard = Some(Arc::clone(&job.cancel));
                                        drop(guard);
                                        let _ = job_tx.send(job);
                                    }
                                }
                                Err(e) => {
                                    eprintln!("[pool-miner] ignoring invalid job from pool: {e}");
                                    telemetry.update(|s| s.last_error = Some(e));
                                }
                            }
                        }
                        Ok(PoolServerMsg::ShareAck {
                            accepted,
                            block_found,
                            share_difficulty,
                            pending_grains,
                            paid_grains,
                            accepted_shares,
                            rejected_shares,
                            reason,
                            ..
                        }) => {
                            live_share_diff.store(share_difficulty.max(1), Ordering::Relaxed);
                            if block_found {
                                eprintln!("[pool-miner] BLOCK FOUND BY POOL! awaiting maturity");
                            }
                            if !accepted {
                                eprintln!(
                                    "[pool-miner] share rejected: {}",
                                    reason.as_deref().unwrap_or("unknown")
                                );
                            }
                            telemetry.update(|s| {
                                s.share_difficulty = share_difficulty;
                                s.pending_grains = pending_grains;
                                s.paid_grains = paid_grains;
                                s.accepted_shares = accepted_shares;
                                s.rejected_shares = rejected_shares;
                                if block_found {
                                    s.blocks_found += 1;
                                }
                                if !accepted {
                                    s.last_error = reason;
                                }
                            });
                        }
                        Ok(PoolServerMsg::Pong {
                            pool_hps,
                            workers,
                            pending_grains,
                            ..
                        }) => {
                            telemetry.update(|s| {
                                s.pool_hps = pool_hps;
                                s.pool_workers = workers;
                                s.pending_grains = pending_grains;
                            });
                        }
                        Ok(PoolServerMsg::Error { code, message }) => {
                            eprintln!("[pool-miner] server error ({code}): {message}");
                            telemetry.update(|s| s.last_error = Some(format!("{code}: {message}")));
                        }
                        Err(e) => {
                            eprintln!("[pool-miner] malformed pool frame: {e}");
                        }
                    },
                    Ok(Message::Ping(payload)) => {
                        let _ = ws.send(Message::Pong(payload));
                    }
                    Ok(Message::Close(_)) => {
                        telemetry.update(|s| s.last_error = Some("pool closed connection".into()));
                        break 'session;
                    }
                    Ok(_) => {}
                    Err(ref e) if is_would_block_ws(e) => break,
                    Err(e) => {
                        telemetry.update(|s| s.last_error = Some(format!("WS read error: {e}")));
                        break 'session;
                    }
                }
            }

            // 2. Drain up to 8 queued shares per tick so incoming WS jobs never starve behind a backlog.
            for _ in 0..8 {
                let Ok(ev) = share_rx.try_recv() else {
                    break;
                };
                if !active_job_ids.is_empty() && !active_job_ids.contains(&ev.job_id) {
                    continue;
                }
                let cur_d = live_share_diff.load(Ordering::Relaxed);
                if cur_d >= 16 && current_target_bits != 0 {
                    if let Ok(min_grace_target) =
                        effective_share_target((cur_d / 4).max(1), current_target_bits)
                    {
                        if U256::from_be_bytes(&ev.hit.hash) > min_grace_target {
                            continue;
                        }
                    }
                }
                let diff = hash_difficulty_approx(&ev.hit.hash);
                let submit = PoolClientMsg::Submit {
                    req_id,
                    job_id: ev.job_id,
                    nonce: ev.hit.nonce,
                    hash_hex: hex::encode(ev.hit.hash),
                    reported_hps: telemetry.hashrate.load(Ordering::Relaxed),
                };
                req_id = req_id.wrapping_add(1);
                eprintln!(
                    "[pool-miner] submitting share diff≈{} nonce={} hash={}..",
                    diff,
                    ev.hit.nonce,
                    hex::encode(&ev.hit.hash[..6])
                );
                if let Err(e) = ws.send(Message::Text(
                    serde_json::to_string(&submit).unwrap().into(),
                )) {
                    telemetry.update(|s| s.last_error = Some(format!("WS submit failed: {e}")));
                    break 'session;
                }
            }

            // 3. Send an early Ping after 3s (so pool learns initial hashrate fast), then every 15s.
            let ping_due = (!sent_initial_ping && connected_at.elapsed() >= Duration::from_secs(3))
                || last_ping.elapsed() >= Duration::from_secs(15);
            if ping_due {
                sent_initial_ping = true;
                last_ping = Instant::now();
                let ping = PoolClientMsg::Ping {
                    ts: now_unix_secs(),
                    reported_hps: telemetry.hashrate.load(Ordering::Relaxed),
                };
                if let Err(e) = ws.send(Message::Text(serde_json::to_string(&ping).unwrap().into()))
                {
                    telemetry.update(|s| s.last_error = Some(format!("WS ping failed: {e}")));
                    break 'session;
                }
            }
        }

        // Pause hashing while disconnected before attempting reconnect.
        if let Some(prev) = active_job_cancel.lock().unwrap().take() {
            prev.store(true, Ordering::SeqCst);
        }
        let _ = ws.close(None);
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let slept = Instant::now();
        while !stop.load(Ordering::Relaxed) && slept.elapsed() < backoff {
            thread::sleep(Duration::from_millis(100));
        }
    }

    if let Some(prev) = active_job_cancel.lock().unwrap().take() {
        prev.store(true, Ordering::SeqCst);
    }
    miner_done.store(true, Ordering::SeqCst);
    telemetry.update(|s| s.connected = false);
    drop(job_tx);
    let _ = worker_thread.join();
    let _ = sampler_thread.join();

    let snap = telemetry.snapshot();
    Ok(PoolMineStats {
        total_hashes: telemetry.total_hashes.load(Ordering::Relaxed),
        accepted_shares: snap.accepted_shares,
        rejected_shares: snap.rejected_shares,
        blocks_found: snap.blocks_found,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::{Network, NetworkParams};
    use crate::pow::genesis_randomx_seed;

    #[test]
    fn pool_protocol_roundtrip_and_share_range_mining() {
        let client_msg = PoolClientMsg::Hello {
            protocol: PROTOCOL_VERSION.into(),
            address: "xsl1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqp9f5qf".into(),
            worker: "rig-1".into(),
            agent: "scruple/test".into(),
            reported_hps: 1200,
        };
        let encoded = serde_json::to_string(&client_msg).unwrap();
        let decoded: PoolClientMsg = serde_json::from_str(&encoded).unwrap();
        assert_eq!(client_msg, decoded);

        // Verify mine_pool_range finds shares strictly inside its disjoint nonce slice.
        let params = NetworkParams::for_network(Network::Devnet);
        let seed = genesis_randomx_seed(&params);
        let header = BlockHeader {
            version: 1,
            prev_hash: [0x11; 32],
            merkle_root: [0x22; 32],
            timestamp: 1_796_256_000,
            target_bits: params.initial_target_bits,
            nonce: 0,
        };
        let share_target = effective_share_target(2, params.initial_target_bits).unwrap();
        let mut miner = RandomXMiner::new(RandomXMode::Light);
        let cancel = Arc::new(AtomicBool::new(false));
        let counter = Arc::new(AtomicU64::new(0));
        let (tx, rx) = mpsc::channel();
        let slice_start = 1u64 << 40;
        let slice_end = slice_start + 31;
        miner
            .mine_pool_range(
                seed,
                header,
                slice_start,
                slice_end,
                share_target,
                2,
                cancel,
                counter.clone(),
                None,
                tx,
            )
            .unwrap();
        assert_eq!(counter.load(Ordering::Relaxed), 32);
        let hits: Vec<PoolShareHit> = rx.try_iter().collect();
        assert!(
            !hits.is_empty(),
            "difficulty-2 target should emit shares in 32 hashes"
        );
        for hit in hits {
            assert!(hit.nonce >= slice_start && hit.nonce <= slice_end);
            assert!(U256::from_be_bytes(&hit.hash) <= share_target);
        }
    }

    #[test]
    fn dynamic_share_difficulty_tightens_live_without_restart() {
        let params = NetworkParams::for_network(Network::Devnet);
        let seed = genesis_randomx_seed(&params);
        let header = BlockHeader {
            version: 1,
            prev_hash: [0x33; 32],
            merkle_root: [0x44; 32],
            timestamp: 1_796_256_000,
            target_bits: params.initial_target_bits,
            nonce: 0,
        };
        let high_diff = 10_000_000_000u64;
        let start_target = effective_share_target(1, params.initial_target_bits).unwrap();
        let tight_target = effective_share_target(high_diff, params.initial_target_bits).unwrap();
        let live_diff = Arc::new(AtomicU64::new(high_diff));
        let mut miner = RandomXMiner::new(RandomXMode::Light);
        let cancel = Arc::new(AtomicBool::new(false));
        let counter = Arc::new(AtomicU64::new(0));
        let (tx, rx) = mpsc::channel();
        let slice_start = 1u64 << 40;
        let slice_end = slice_start + 63;
        miner
            .mine_pool_range_dynamic(
                seed,
                header,
                slice_start,
                slice_end,
                start_target,
                1,
                cancel,
                counter.clone(),
                None,
                Some(live_diff),
                tx,
            )
            .unwrap();
        assert_eq!(counter.load(Ordering::Relaxed), 64);
        for hit in rx.try_iter() {
            assert!(U256::from_be_bytes(&hit.hash) <= tight_target);
        }
    }
}
