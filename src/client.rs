//! The network side: a tokio runtime on its own thread that browses mDNS for ESPHome nodes,
//! merges them with the configured ones and keeps one [`session`] task per
//! node that should be connected. Everything it learns goes out through [`Events`].

use crate::light::{LightInfo, LightState, NodeIdentity};
use crate::mapping::MappingOptions;
use crate::node::{self, Discovered, Target, normalize_name};
use crate::queue::ColorQueue;
use crate::session::{self, NodeTask};
use crate::settings::{NodeConfig, clamp_interval};
use esphome_client::discovery::{self, DeviceInfo, ResultStream};
use openrgb_plugin::LogLevel;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;

const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeStatus {
    /// Not connecting (disabled, or missing an encryption key).
    Idle,
    Connecting,
    Connected,
    /// Settings problem: no retry until the settings change.
    Failed,
    /// Will retry.
    Disconnected,
}

/// Receives everything the network side learns. Called on the client thread.
pub trait Events: Send + Sync + 'static {
    /// The set of known nodes changed (configured or discovered).
    fn nodes_changed(&self, targets: &[Target]);
    fn node_status(&self, node: &str, status: NodeStatus, text: &str);
    fn node_info(&self, node: &str, identity: &NodeIdentity);
    /// A (re)connected node listed its RGB lights; colours for them go into `queue`.
    fn lights_loaded(&self, node: &str, queue: &Arc<ColorQueue>, lights: Vec<LightInfo>);
    fn light_state(&self, node: &str, entity_key: u32, state: &LightState);
    /// The node is no longer connected on purpose (removed, disabled): drop its lights.
    fn node_removed(&self, node: &str);
    fn message(&self, level: LogLevel, text: &str);
}

/// Settings the connection tasks read on every command.
pub struct Options {
    interval_ms: AtomicU64,
    black_turns_off: AtomicBool,
}

impl Options {
    pub fn new(interval_ms: i64, black_turns_off: bool) -> Self {
        Self {
            interval_ms: AtomicU64::new(clamp_interval(interval_ms)),
            black_turns_off: AtomicBool::new(black_turns_off),
        }
    }

    pub fn set(&self, interval_ms: i64, black_turns_off: bool) {
        self.interval_ms
            .store(clamp_interval(interval_ms), Ordering::Relaxed);
        self.black_turns_off
            .store(black_turns_off, Ordering::Relaxed);
    }

    pub fn interval_ms(&self) -> u64 {
        self.interval_ms.load(Ordering::Relaxed)
    }

    pub fn mapping(&self) -> MappingOptions {
        MappingOptions {
            black_turns_off: self.black_turns_off.load(Ordering::Relaxed),
        }
    }
}

enum Control {
    Configure {
        nodes: Vec<NodeConfig>,
        discovery: bool,
    },
    Shutdown,
}

/// Owns the client thread; dropping it disconnects every node and joins the thread.
pub struct Client {
    tx: UnboundedSender<Control>,
    thread: Option<JoinHandle<()>>,
}

impl Client {
    /// Starts the client thread (idle until [`Client::configure`]).
    ///
    /// # Errors
    /// When the thread cannot be spawned.
    pub fn spawn(events: Arc<dyn Events>, options: Arc<Options>) -> std::io::Result<Self> {
        let (tx, rx) = unbounded_channel();
        let thread = std::thread::Builder::new()
            .name("esphome-client".into())
            .spawn(move || {
                match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt.block_on(supervise(rx, events, options)),
                    Err(e) => events.message(LogLevel::Error, &format!("Cannot start: {e}")),
                }
            })?;
        Ok(Self {
            tx,
            thread: Some(thread),
        })
    }

    /// Connects to exactly the nodes these settings describe (plus discovered ones).
    pub fn configure(&self, nodes: Vec<NodeConfig>, discovery: bool) {
        // Only fails when the thread is gone, which it has reported itself.
        let _ = self.tx.send(Control::Configure { nodes, discovery });
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.tx.send(Control::Shutdown);
        if let Some(thread) = self.thread.take() {
            // A panic on the client thread has already been reported by the runtime.
            let _ = thread.join();
        }
    }
}

fn to_discovered(info: &DeviceInfo) -> Option<Discovered> {
    let attributes = info.attributes();
    Some(Discovered {
        name: normalize_name(info.hostname()),
        addr: info.socket_address()?,
        encrypted: info.has_encryption(),
        friendly_name: attributes.get("friendly_name").cloned().unwrap_or_default(),
    })
}

/// The next node found, or `None` when browsing stopped. Never resolves without a browser.
async fn next_found(browser: &mut Option<ResultStream>) -> Option<Discovered> {
    let Some(stream) = browser else {
        return std::future::pending().await;
    };
    loop {
        match stream.next().await {
            Ok(info) => {
                if let Some(found) = to_discovered(&info) {
                    return Some(found);
                }
            }
            Err(_) => return None,
        }
    }
}

struct Running {
    target: Target,
    // Dropping the sender stops the task.
    _stop: oneshot::Sender<()>,
    handle: tokio::task::JoinHandle<()>,
}

struct Supervisor {
    events: Arc<dyn Events>,
    options: Arc<Options>,
    configs: Vec<NodeConfig>,
    discovered: BTreeMap<String, Discovered>,
    running: HashMap<String, Running>,
    queues: HashMap<String, Arc<ColorQueue>>,
}

impl Supervisor {
    /// Starts and stops connections to match the settings and discovered nodes.
    /// `retry_failed` also restarts connections that gave up (wrong credentials).
    fn reconcile(&mut self, retry_failed: bool) {
        let found: Vec<Discovered> = self.discovered.values().cloned().collect();
        let targets = node::targets(&self.configs, &found);
        let wanted = |key: &str| targets.iter().find(|t| t.key == key && t.runs());

        let stale: Vec<String> = self
            .running
            .iter()
            .filter(|(key, run)| {
                wanted(key) != Some(&run.target) || (retry_failed && run.handle.is_finished())
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in stale {
            self.running.remove(&key); // drops the stop sender
            if wanted(&key).is_none() {
                self.queues.remove(&key);
                self.events.node_removed(&key);
            }
        }
        for target in &targets {
            if !target.enabled {
                self.events
                    .node_status(&target.key, NodeStatus::Idle, "Disabled");
            } else if target.needs_key {
                self.events.node_status(
                    &target.key,
                    NodeStatus::Idle,
                    "Encryption key needed: add the node below with its key",
                );
            } else if !self.running.contains_key(&target.key) {
                self.start(target.clone());
            }
        }
        self.events.nodes_changed(&targets);
    }

    fn start(&mut self, target: Target) {
        let queue = self.queues.entry(target.key.clone()).or_default().clone();
        let (stop, stopped) = oneshot::channel();
        let task = NodeTask {
            target: target.clone(),
            queue,
            events: self.events.clone(),
            options: self.options.clone(),
        };
        let handle = tokio::spawn(session::run(task, stopped));
        self.running.insert(
            target.key.clone(),
            Running {
                target,
                _stop: stop,
                handle,
            },
        );
    }

    /// Stops every connection, giving them a moment to say goodbye to their node.
    async fn shutdown(&mut self) {
        let handles: Vec<_> = self.running.drain().map(|(_, run)| run.handle).collect();
        let all = async {
            for handle in handles {
                let _ = handle.await;
            }
        };
        let _ = tokio::time::timeout(SHUTDOWN_GRACE, all).await;
    }
}

fn start_browsing(events: &dyn Events) -> Option<ResultStream> {
    match discovery::Client::default().discover() {
        Ok(stream) => Some(stream),
        Err(e) => {
            events.message(
                LogLevel::Warning,
                &format!("mDNS discovery unavailable: {e}"),
            );
            None
        }
    }
}

async fn supervise(
    mut rx: UnboundedReceiver<Control>,
    events: Arc<dyn Events>,
    options: Arc<Options>,
) {
    let mut sup = Supervisor {
        events,
        options,
        configs: Vec::new(),
        discovered: BTreeMap::new(),
        running: HashMap::new(),
        queues: HashMap::new(),
    };
    let mut browser: Option<ResultStream> = None;
    loop {
        tokio::select! {
            control = rx.recv() => match control {
                Some(Control::Configure { nodes, discovery }) => {
                    sup.configs = nodes;
                    if discovery && browser.is_none() {
                        browser = start_browsing(sup.events.as_ref());
                    } else if !discovery {
                        browser = None;
                        sup.discovered.clear();
                    }
                    sup.reconcile(true);
                }
                Some(Control::Shutdown) | None => break,
            },
            found = next_found(&mut browser) => if let Some(found) = found {
                if sup.discovered.get(&found.name) != Some(&found) {
                    sup.discovered.insert(found.name.clone(), found);
                    sup.reconcile(false);
                }
            } else {
                browser = None;
                sup.events.message(LogLevel::Warning, "mDNS discovery stopped");
            },
        }
    }
    drop(browser);
    sup.shutdown().await;
}
