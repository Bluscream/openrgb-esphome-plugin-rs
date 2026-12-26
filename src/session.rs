//! One node's connection: connect, list its lights, subscribe to their states, send queued
//! colours, answer pings, notice a silent peer, and reconnect with exponential back-off.
//!
//! The socket is read by its own task (reading is not cancel-safe in the middle of a frame);
//! this task is the only writer and never drops a write half-way.

use crate::client::{Events, NodeStatus, Options};
use crate::light::{LightInfo, LightState, NodeIdentity};
use crate::mapping::{command, effect_command};
use crate::node::{Target, normalize_name};
use crate::queue::{ColorQueue, Order};
use esphome_client::error::{ClientError, ConnectionError, MessageDecodeError, ProtocolError};
use esphome_client::types::{
    DeviceInfoRequest, DisconnectRequest, DisconnectResponse, EspHomeMessage, ListEntitiesRequest,
    PingRequest, PingResponse, SubscribeStatesRequest,
};
use esphome_client::{EspHomeClient, EspHomeClientWriteStream};
use std::collections::BTreeMap;
use std::fmt::Debug;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{Instant, MissedTickBehavior, interval, sleep, sleep_until};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const PING_INTERVAL: Duration = Duration::from_secs(20);
/// Nothing heard for this long (not even a ping answer): the node is gone.
const SILENCE_LIMIT: Duration = Duration::from_secs(60);
const BACKOFF_START: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(30);
const CLIENT_INFO: &str = concat!("OpenRGB ESPHome plugin ", env!("CARGO_PKG_VERSION"));

pub struct NodeTask {
    pub target: Target,
    /// The node's addresses as they are found; starts with the target's.
    pub addresses: watch::Receiver<Vec<String>>,
    pub queue: Arc<ColorQueue>,
    pub events: Arc<dyn Events>,
    pub options: Arc<Options>,
}

/// How a connection attempt ended.
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Stopped,
    /// Wrong or missing credentials, or an incompatible node: retrying cannot help.
    Fatal(String),
    Lost {
        reason: String,
        was_up: bool,
    },
}

/// Sorts connection errors into "fix your settings" and "try again later". The messages never
/// contain key material.
fn classify(error: &ClientError) -> Outcome {
    let fatal = |text: &str| Outcome::Fatal(text.to_owned());
    match error {
        ClientError::Authentication { .. } => fatal("Password rejected by the node."),
        ClientError::Protocol(ProtocolError::UnexpectedEncryption) => {
            fatal("The node uses encryption: add its encryption key.")
        }
        ClientError::Protocol(ProtocolError::UnexpectedPlain) => {
            fatal("The node does not use encryption: remove the encryption key.")
        }
        ClientError::Connection(ConnectionError::NoiseHandshake { reason })
            if reason.contains("Invalid noise key") =>
        {
            fatal("The encryption key is not a valid ESPHome key.")
        }
        ClientError::Connection(ConnectionError::NoiseHandshake { .. }) => {
            fatal("Encryption key rejected by the node.")
        }
        ClientError::ProtocolMismatch { actual, .. } => Outcome::Fatal(format!(
            "The node speaks API version {actual}, which this plugin does not support."
        )),
        other => Outcome::Lost {
            reason: other.to_string(),
            was_up: false,
        },
    }
}

/// The addresses to try, in order: the last one that worked goes first.
fn in_order(mut addresses: Vec<String>, last_good: Option<&String>) -> Vec<String> {
    if let Some(at) = addresses.iter().position(|a| Some(a) == last_good) {
        addresses[..=at].rotate_right(1);
    }
    addresses
}

/// Names the address in a failure text unless it is already there.
fn at_address(address: &str, reason: String) -> String {
    if reason.contains(address) {
        reason
    } else {
        format!("{address}: {reason}")
    }
}

/// How trying a node's addresses once ended.
struct Round {
    outcome: Outcome,
    /// The address that got as far as a working connection.
    worked: Option<String>,
}

/// Connects to the first address that works and stays there until the connection ends. Only
/// fatal when every address is: a stale one may belong to another node by now.
async fn round(task: &NodeTask, addresses: &[String], stop: &mut oneshot::Receiver<()>) -> Round {
    let mut fatal = None;
    let mut lost: Vec<String> = Vec::new();
    for address in addresses {
        task.events.node_address(&task.target.key, address);
        task.events.node_status(
            &task.target.key,
            NodeStatus::Connecting,
            &format!("Connecting to {address}"),
        );
        match session(task, address, addresses.len() > 1, stop).await {
            Outcome::Stopped => {
                return Round {
                    outcome: Outcome::Stopped,
                    worked: None,
                };
            }
            Outcome::Fatal(text) => {
                fatal.get_or_insert((address, text));
            }
            Outcome::Lost { reason, was_up } => {
                let reason = at_address(address, reason);
                if was_up {
                    return Round {
                        outcome: Outcome::Lost { reason, was_up },
                        worked: Some(address.clone()),
                    };
                }
                lost.push(reason);
            }
        }
    }
    let outcome = match fatal {
        Some((_, text)) if lost.is_empty() => Outcome::Fatal(text),
        fatal => {
            lost.extend(fatal.map(|(address, text)| at_address(address, text)));
            Outcome::Lost {
                reason: lost.join("; "),
                was_up: false,
            }
        }
    };
    Round {
        outcome,
        worked: None,
    }
}

/// Runs until `stop` fires or its sender is dropped.
pub async fn run(mut task: NodeTask, mut stop: oneshot::Receiver<()>) {
    let key = task.target.key.clone();
    let mut backoff = BACKOFF_START;
    let mut last_good = None;
    loop {
        let known = task.addresses.borrow_and_update().clone();
        let round = round(&task, &in_order(known, last_good.as_ref()), &mut stop).await;
        last_good = round.worked.or(last_good);
        match round.outcome {
            Outcome::Stopped => return,
            Outcome::Fatal(text) => {
                // The next "Save" or a new address restarts finished tasks.
                task.events.node_status(&key, NodeStatus::Failed, &text);
                return;
            }
            Outcome::Lost { reason, was_up } => {
                if was_up {
                    backoff = BACKOFF_START;
                }
                task.events.node_status(
                    &key,
                    NodeStatus::Disconnected,
                    &format!("{reason} - retrying in {} s", backoff.as_secs()),
                );
                tokio::select! {
                    _ = &mut stop => return,
                    () = sleep(backoff) => backoff = (backoff * 2).min(BACKOFF_MAX),
                    // A new address: no reason to wait.
                    Ok(()) = task.addresses.changed() => {}
                }
            }
        }
    }
}

async fn connect(target: &Target, address: &str) -> Result<EspHomeClient, ClientError> {
    let mut builder = EspHomeClient::builder()
        .address(address)
        .timeout(CONNECT_TIMEOUT)
        .client_info(CLIENT_INFO)
        .without_ping_handling();
    if let Some(key) = &target.credentials.encryption_key {
        builder = builder.key(key);
    }
    if let Some(password) = &target.credentials.password {
        builder = builder.password(password);
    }
    builder.connect().await
}

type Received = Result<EspHomeMessage, String>;

/// Forwards everything the node sends. Messages from newer firmware that this protocol version
/// does not know are skipped; any other error ends the connection.
async fn read_loop(mut client: EspHomeClient, tx: mpsc::Sender<Received>) {
    loop {
        let item = match client.try_read().await {
            Ok(message) => Ok(message),
            Err(ClientError::Protocol(ProtocolError::MessageDecode(
                MessageDecodeError::UnknownMessageType { .. },
            ))) => continue,
            Err(e) => Err(e.to_string()),
        };
        let end = item.is_err();
        if tx.send(item).await.is_err() || end {
            return;
        }
    }
}

/// Aborts the reader task when the session ends, which also closes the socket.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// One connection to `address`. With `check_name`, a node with another name is refused.
async fn session(
    task: &NodeTask,
    address: &str,
    check_name: bool,
    stop: &mut oneshot::Receiver<()>,
) -> Outcome {
    let client = tokio::select! {
        _ = &mut *stop => return Outcome::Stopped,
        result = connect(&task.target, address) => match result {
            Ok(client) => client,
            Err(e) => return classify(&e),
        },
    };
    let (tx, mut rx) = mpsc::channel(64);
    let mut conn = Connection::new(task, client.write_stream(), check_name);
    let _reader = AbortOnDrop(tokio::spawn(read_loop(client, tx)));
    if let Err(lost) = conn.start().await {
        return lost;
    }
    let mut keepalive = interval(PING_INTERVAL);
    keepalive.set_missed_tick_behavior(MissedTickBehavior::Delay);
    keepalive.reset();
    loop {
        let deadline = conn.next_deadline();
        tokio::select! {
            biased;
            _ = &mut *stop => {
                // Best effort: the node notices a dropped socket anyway.
                let _ = conn.writer.try_write(DisconnectRequest::default()).await;
                return Outcome::Stopped;
            }
            message = rx.recv() => {
                let result = match message {
                    Some(Ok(message)) => conn.handle(message).await,
                    Some(Err(reason)) => Err(conn.lost(reason)),
                    None => Err(conn.lost("Connection closed".into())),
                };
                if let Err(outcome) = result {
                    return outcome;
                }
            }
            () = task.queue.submitted(), if conn.listed => {}
            () = sleep_until(deadline.unwrap_or_else(Instant::now)), if deadline.is_some() => {}
            _ = keepalive.tick() => {
                if conn.last_heard.elapsed() > SILENCE_LIMIT {
                    return conn.lost("The node stopped answering".into());
                }
                if let Err(lost) = conn.send(PingRequest::default()).await {
                    return lost;
                }
            }
        }
        if let Err(lost) = conn.flush().await {
            return lost;
        }
    }
}

struct Connection<'a> {
    task: &'a NodeTask,
    writer: EspHomeClientWriteStream,
    check_name: bool,
    identity: Option<NodeIdentity>,
    listing: Vec<LightInfo>,
    lights: BTreeMap<u32, LightInfo>,
    listed: bool,
    last_heard: Instant,
}

impl<'a> Connection<'a> {
    fn new(task: &'a NodeTask, writer: EspHomeClientWriteStream, check_name: bool) -> Self {
        Self {
            task,
            writer,
            check_name,
            identity: None,
            listing: Vec::new(),
            lights: BTreeMap::new(),
            listed: false,
            last_heard: Instant::now(),
        }
    }

    fn key(&self) -> &str {
        &self.task.target.key
    }

    fn lost(&self, reason: String) -> Outcome {
        Outcome::Lost {
            reason,
            was_up: self.listed,
        }
    }

    async fn send<M: Into<EspHomeMessage> + Debug>(&self, message: M) -> Result<(), Outcome> {
        self.writer
            .try_write(message)
            .await
            .map_err(|e| self.lost(format!("Send failed: {e}")))
    }

    async fn start(&self) -> Result<(), Outcome> {
        self.send(DeviceInfoRequest::default()).await?;
        self.send(ListEntitiesRequest::default()).await
    }

    fn identity(&self) -> NodeIdentity {
        self.identity.clone().unwrap_or_else(|| NodeIdentity {
            name: self.task.target.key.clone(),
            friendly_name: self.task.target.label.clone(),
            ..NodeIdentity::default()
        })
    }

    async fn handle(&mut self, message: EspHomeMessage) -> Result<(), Outcome> {
        self.last_heard = Instant::now();
        match message {
            EspHomeMessage::DeviceInfoResponse(info) => {
                let identity = NodeIdentity::from_response(&info);
                // Several addresses are only known for nodes found by name, so the key is one.
                if self.check_name && normalize_name(&identity.name) != self.key() {
                    return Err(self.lost(format!("Another node ({}) answers", identity.name)));
                }
                self.task.events.node_info(self.key(), &identity);
                self.identity = Some(identity);
            }
            EspHomeMessage::ListEntitiesLightResponse(entity) if !self.listed => {
                if let Some(light) = LightInfo::from_entity(&self.identity(), &entity) {
                    self.listing.push(light);
                }
            }
            EspHomeMessage::ListEntitiesDoneResponse(_) if !self.listed => {
                self.listed_done().await?;
            }
            EspHomeMessage::LightStateResponse(response) => {
                if let Some(light) = self.lights.get_mut(&response.key) {
                    let state = LightState::from_response(&response);
                    self.task
                        .queue
                        .observe(response.key, state.color, &state.effect);
                    self.task
                        .events
                        .light_state(&self.task.target.key, response.key, &state);
                    light.state = state;
                }
            }
            EspHomeMessage::PingRequest(_) => self.send(PingResponse::default()).await?,
            EspHomeMessage::DisconnectRequest(_) => {
                let _ = self.send(DisconnectResponse::default()).await;
                return Err(self.lost("The node closed the connection".into()));
            }
            _ => {}
        }
        Ok(())
    }

    async fn listed_done(&mut self) -> Result<(), Outcome> {
        let lights = std::mem::take(&mut self.listing);
        self.lights = lights.iter().map(|l| (l.entity_key, l.clone())).collect();
        self.listed = true;
        self.task.queue.reset_sent();
        let identity = self.identity();
        let text = format!(
            "Connected, {} RGB light{} (ESPHome {})",
            lights.len(),
            if lights.len() == 1 { "" } else { "s" },
            if identity.esphome_version.is_empty() {
                "?"
            } else {
                &identity.esphome_version
            },
        );
        self.task
            .events
            .lights_loaded(self.key(), &self.task.queue, lights);
        self.task
            .events
            .node_status(self.key(), NodeStatus::Connected, &text);
        self.send(SubscribeStatesRequest::default()).await
    }

    fn next_deadline(&self) -> Option<Instant> {
        if !self.listed {
            return None;
        }
        let queue = &self.task.queue;
        let due = queue.next_due_at(self.task.options.interval_ms())?;
        Some(Instant::now() + Duration::from_millis(due.saturating_sub(queue.now_ms())))
    }

    async fn flush(&mut self) -> Result<(), Outcome> {
        if !self.listed {
            return Ok(());
        }
        let queue = &self.task.queue;
        let options = &self.task.options;
        for (key, order) in queue.take_due_at(queue.now_ms(), options.interval_ms()) {
            let Some(light) = self.lights.get_mut(&key) else {
                continue;
            };
            let request = match order {
                Order::Color(color) => command(light, color, options.mapping()),
                Order::Effect(effect) => {
                    let request = effect_command(light, &effect);
                    // A colour may follow before the node reports the effect, and must stop it.
                    light.state.effect = effect;
                    request
                }
            };
            self.send(request).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_fatal(e: &ClientError) -> bool {
        matches!(classify(e), Outcome::Fatal(_))
    }

    #[test]
    fn credential_problems_are_fatal() {
        assert!(is_fatal(&ClientError::Authentication {
            reason: "Invalid password".into()
        }));
        assert!(is_fatal(&ProtocolError::UnexpectedEncryption.into()));
        assert!(is_fatal(&ProtocolError::UnexpectedPlain.into()));
        assert!(is_fatal(&ClientError::ProtocolMismatch {
            expected: "1.16".into(),
            actual: "2.0".into()
        }));
    }

    #[test]
    fn key_errors_do_not_echo_the_reason() {
        let invalid = ConnectionError::NoiseHandshake {
            reason: "Invalid noise key: Invalid symbol 33, offset 5.".into(),
        };
        let Outcome::Fatal(text) = classify(&invalid.into()) else {
            panic!("not fatal");
        };
        assert!(!text.contains("symbol"), "{text}");

        let rejected = ConnectionError::NoiseHandshake {
            reason: "Incorrect preamble: Some(1), Handshake MAC failure".into(),
        };
        assert_eq!(
            classify(&rejected.into()),
            Outcome::Fatal("Encryption key rejected by the node.".into())
        );
    }

    #[test]
    fn network_problems_are_retried() {
        let outcome = classify(&ClientError::Timeout { timeout_ms: 10 });
        assert!(matches!(outcome, Outcome::Lost { was_up: false, .. }));
    }

    #[test]
    fn last_good_address_goes_first() {
        let all = || ["a", "b", "c"].map(String::from).to_vec();
        assert_eq!(in_order(all(), None), ["a", "b", "c"]);
        assert_eq!(in_order(all(), Some(&"c".into())), ["c", "a", "b"]);
        assert_eq!(in_order(all(), Some(&"gone".into())), ["a", "b", "c"]);
    }

    #[test]
    fn failures_name_the_address_once() {
        assert_eq!(at_address("h:1", "to h:1 failed".into()), "to h:1 failed");
        assert_eq!(at_address("h:1", "timed out".into()), "h:1: timed out");
    }

    #[derive(Default)]
    struct Recorder(std::sync::Mutex<Vec<(NodeStatus, String)>>);

    impl Events for Recorder {
        fn nodes_changed(&self, _: &[Target]) {}
        fn node_status(&self, _: &str, status: NodeStatus, text: &str) {
            self.0.lock().unwrap().push((status, text.to_owned()));
        }
        fn node_address(&self, _: &str, _: &str) {}
        fn node_info(&self, _: &str, _: &NodeIdentity) {}
        fn lights_loaded(&self, _: &str, _: &Arc<ColorQueue>, _: Vec<LightInfo>) {}
        fn light_state(&self, _: &str, _: u32, _: &LightState) {}
        fn node_removed(&self, _: &str) {}
        fn message(&self, _: openrgb_plugin::LogLevel, _: &str) {}
    }

    async fn listener() -> (tokio::net::TcpListener, String) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        (listener, address)
    }

    async fn accepts(listener: &tokio::net::TcpListener) {
        tokio::time::timeout(Duration::from_secs(5), listener.accept())
            .await
            .expect("not contacted")
            .unwrap();
    }

    /// Refused at the first address: the second is tried at once, and an address found while
    /// waiting for the next retry is tried without waiting for it.
    #[tokio::test]
    async fn other_addresses_are_tried() {
        let (closed, dead) = listener().await;
        drop(closed);
        let (second, second_address) = listener().await;
        let (late, late_address) = listener().await;
        let addresses = vec![dead.clone(), second_address.clone()];
        let (tx, rx) = watch::channel(addresses.clone());
        let events = Arc::new(Recorder::default());
        let task = NodeTask {
            target: Target {
                key: "desk".into(),
                label: "desk".into(),
                addresses,
                credentials: crate::node::Credentials::default(),
                source: crate::node::Source::Discovered,
                needs_key: false,
                enabled: true,
            },
            addresses: rx,
            queue: Arc::new(ColorQueue::default()),
            events: events.clone(),
            options: Arc::new(Options::new(50, true)),
        };
        let (stop, stopped) = oneshot::channel();
        let handle = tokio::spawn(run(task, stopped));
        accepts(&second).await; // and hangs up
        tx.send(vec![late_address, dead.clone(), second_address.clone()])
            .unwrap();
        accepts(&late).await;
        drop(stop);
        handle.await.unwrap();

        let log = events.0.lock().unwrap();
        let (_, text) = log
            .iter()
            .find(|(status, _)| *status == NodeStatus::Disconnected)
            .expect("reported");
        assert!(
            text.contains(&dead) && text.contains(&second_address),
            "names both addresses: {text}"
        );
    }
}
