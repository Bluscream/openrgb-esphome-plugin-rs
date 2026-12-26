//! The network side: a tokio runtime on its own thread that browses mDNS for ESPHome nodes,
//! merges them with the configured ones and keeps one [`session`] task per
//! node that should be connected. Everything it learns goes out through [`Events`].

use crate::discovery::{self, Browser};
use crate::light::{LightInfo, LightState, NodeIdentity};
use crate::mapping::MappingOptions;
use crate::node::{self, Discovered, Target};
use crate::queue::ColorQueue;
use crate::session::{self, NodeTask};
use crate::settings::{NodeConfig, clamp_interval};
use openrgb_plugin::LogLevel;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::{oneshot, watch};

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
    /// The address now being used for the node, one of [`Target::addresses`].
    fn node_address(&self, node: &str, address: &str);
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

/// The next node found, or `None` when browsing stopped. Never resolves without a browser.
async fn next_found(browser: Option<&Browser>) -> Option<Discovered> {
    match browser {
        Some(browser) => browser.next().await,
        None => std::future::pending().await,
    }
}

struct Running {
    target: Target,
    /// Tells the task about addresses found later.
    addresses: watch::Sender<Vec<String>>,
    // Dropping the sender stops the task.
    _stop: oneshot::Sender<()>,
    handle: tokio::task::JoinHandle<()>,
}

impl Running {
    /// Can this task go on serving `target`? A new address alone does not disturb a connection,
    /// but a task that gave up gets another chance with it.
    fn serves(&self, target: &Target, retry_failed: bool) -> bool {
        let new_addresses = self.target.addresses != target.addresses;
        let retry = self.handle.is_finished() && (retry_failed || new_addresses);
        !retry
            && self.target.same_connection(target)
            && target
                .addresses
                .iter()
                .any(|a| self.target.addresses.contains(a))
    }

    fn update(&mut self, target: &Target) {
        if self.target.addresses != target.addresses {
            self.target.addresses.clone_from(&target.addresses);
            self.addresses.send_replace(target.addresses.clone());
        }
    }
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
                !wanted(key).is_some_and(|target| run.serves(target, retry_failed))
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
            } else if let Some(run) = self.running.get_mut(&target.key) {
                run.update(target);
            } else {
                self.start(target.clone());
            }
        }
        self.events.nodes_changed(&targets);
    }

    fn start(&mut self, target: Target) {
        let queue = self.queues.entry(target.key.clone()).or_default().clone();
        let (stop, stopped) = oneshot::channel();
        let (addresses, known_addresses) = watch::channel(target.addresses.clone());
        let task = NodeTask {
            target: target.clone(),
            addresses: known_addresses,
            queue,
            events: self.events.clone(),
            options: self.options.clone(),
        };
        let handle = tokio::spawn(session::run(task, stopped));
        self.running.insert(
            target.key.clone(),
            Running {
                target,
                addresses,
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

fn start_browsing(events: &dyn Events) -> Option<Browser> {
    match Browser::start() {
        Ok(browser) => Some(browser),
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
    let mut browser: Option<Browser> = None;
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
            found = next_found(browser.as_ref()) => if let Some(found) = found {
                if discovery::remember(&mut sup.discovered, found) {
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
