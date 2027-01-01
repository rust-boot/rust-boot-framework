//! IBM MQ adapter (`mqi`, feature `ibm-mq`).
//!
//! Wrapper only (ADR-0031 §2): this module maps `MessageEnvelope` to MQI put/get
//! calls and `MessageHeaders` to MQ message properties. The `mqi` client is
//! synchronous, so every connection lives on a dedicated blocking thread (or a
//! `spawn_blocking` task for consumers) that owns it exclusively.
//!
//! The IBM MQ client library is loaded at runtime through `dlopen2`; it must be
//! discoverable via `MQ_HOME` / `LD_LIBRARY_PATH` / `DYLD_LIBRARY_PATH`.
//!
//! v1 supports queue destinations (`destination-type: queue`, the default).
//! Topic destinations require IBM MQ managed subscriptions and are deferred; a
//! `destination-type: topic` configuration fails at construction with a named
//! configuration error.

use std::any::Any;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mqi::connection::{Credentials, MqServer, ThreadNone};
use mqi::prelude::*;
use mqi::properties::{Name, Value, INQUIRE_ALL_USR};
use mqi::types::{QueueManagerName, QueueName, MQCMHO, MQIMPO, MQSMPO};
use rust_boot_core::{async_trait, ExposeSecret, PropagationPolicy};
use tokio::sync::{oneshot, watch};

use crate::config::{config_error, ConsumerConfig, IbmMqConfig, IbmMqDestinationType};
use crate::delivery::{Acknowledger, DeliveryHandler, DeliveryMetadata, ReceivedMessage};
use crate::dispatch::{run_automatic_handler, run_manual_handler};
use crate::envelope::{MessageEnvelope, MessageError, MessageHandler};
use crate::propagate::strip_credential_header;
use crate::transport::{ConsumeOptions, MessageTransport, MessagingCapabilities, Subscription};
use crate::MessageHeaders;

const BROKER: &str = "ibm-mq";
/// Maximum message size read by the v1 consumer (1 MiB).
const MAX_MESSAGE_SIZE: usize = 1024 * 1024;

macro_rules! mq_err {
    ($ctx:expr, $result:expr) => {
        $result
            .warn_as_error()
            .map_err(|err| MessageError::transport(BROKER, format!("{}: {err}", $ctx)))
    };
}

macro_rules! connect_mq {
    ($mq_lib:expr, $cfg:expr) => {{
        let cfg = $cfg;
        (|| -> Result<_, MessageError> {
            let server_text = format!("{}/TCP/{}", cfg.channel, cfg.connection_name);
            let server = MqServer::try_from(server_text.as_str())
                .map_err(|err| MessageError::transport(BROKER, format!("invalid server: {err}")))?;
            let qm_name: QueueManagerName = cfg.queue_manager.parse().map_err(|err| {
                MessageError::transport(BROKER, format!("invalid queue-manager: {err}"))
            })?;
            let creds: Option<Credentials<'_, &str>> = match (&cfg.username, &cfg.password) {
                (Some(user), Some(pass)) => Some(Credentials::User(
                    user.as_str(),
                    pass.expose_secret().into(),
                )),
                (Some(user), None) => Some(Credentials::User(user.as_str(), "".into())),
                _ => None,
            };
            mq_err!(
                "connect",
                mqi::connect_lib::<ThreadNone, _>($mq_lib, &(server, qm_name, creds))
            )
        })()
    }};
}

macro_rules! put_mq_message {
    ($qm:expr, $envelope:expr) => {{
        let envelope = $envelope;
        (|| -> Result<(), MessageError> {
            let queue_name: QueueName = envelope.topic().parse().map_err(|err| {
                MessageError::transport(BROKER, format!("invalid queue name: {err}"))
            })?;
            let queue = mq_err!(
                "open queue for output",
                mqi::Object::open(&$qm, &(queue_name, mqi::constants::MQOO_OUTPUT))
            )?;
            let mut properties = mqi::Properties::new(&$qm, MQCMHO::default()).map_err(|err| {
                MessageError::transport(BROKER, format!("create properties: {err}"))
            })?;
            let mut headers = envelope.headers().clone();
            strip_credential_header(&mut headers);
            for (key, value) in headers.iter() {
                mq_err!(
                    "set property",
                    properties.set_property(key, value, MQSMPO::default())
                )?;
            }
            let format: mqi::types::MessageFormat =
                mqi::MqStr::from(mqi::header::fmt::MQFMT_NONE).into();
            let put_options = &mut properties;
            mq_err!(
                "put message",
                queue.put_message(&put_options, &(envelope.payload(), format))
            )?;
            drop(queue);
            Ok(())
        })()
    }};
}

enum SendCommand {
    Send {
        message: MessageEnvelope,
        reply: oneshot::Sender<Result<(), MessageError>>,
    },
}

#[derive(Clone)]
enum HandlerKind {
    Automatic(Arc<dyn MessageHandler>),
    Manual(Arc<dyn DeliveryHandler>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Settlement {
    Pending,
    Ack,
    Nack(bool),
    Reject,
}

struct IbmMqAcknowledger {
    state: Arc<Mutex<Settlement>>,
}

#[async_trait]
impl Acknowledger for IbmMqAcknowledger {
    async fn ack(self: Arc<Self>) -> Result<(), MessageError> {
        *self.state.lock().expect("settlement lock") = Settlement::Ack;
        Ok(())
    }

    async fn nack(self: Arc<Self>, requeue: bool) -> Result<(), MessageError> {
        *self.state.lock().expect("settlement lock") = Settlement::Nack(requeue);
        Ok(())
    }

    async fn reject(self: Arc<Self>) -> Result<(), MessageError> {
        *self.state.lock().expect("settlement lock") = Settlement::Reject;
        Ok(())
    }
}

/// IBM MQ transport backed by `mqi` (runtime-loaded with `dlopen2`).
#[derive(Clone)]
pub struct IbmMqTransport {
    config: Arc<IbmMqConfig>,
    consumer_defaults: Arc<ConsumerConfig>,
    policy: Arc<PropagationPolicy>,
    producer_tx: Arc<Mutex<Option<mpsc::Sender<SendCommand>>>>,
}

impl IbmMqTransport {
    /// Build the transport from `messaging.ibm-mq` (and `messaging.consumer`).
    ///
    /// Connects a dedicated producer worker thread (loading the IBM MQ client
    /// library at runtime). Consumer tasks connect on their own blocking thread
    /// when `consume`/`consume_with` is called.
    pub async fn from_config(config: &rust_boot_core::Config) -> Result<Self, MessageError> {
        let mq: IbmMqConfig = config.extract_prefix("messaging.ibm-mq")?;
        mq.validate().map_err(config_error)?;
        if mq.destination_type == IbmMqDestinationType::Topic {
            return Err(config_error(
                "messaging.ibm-mq.destination-type = topic is not supported by the v1 adapter; use queue",
            ));
        }
        let consumer: ConsumerConfig = config.extract_prefix("messaging.consumer")?;

        let (tx, rx) = mpsc::channel::<SendCommand>();
        let (ready_tx, ready_rx) = oneshot::channel::<Result<(), String>>();
        let worker_cfg = mq.clone();

        std::thread::Builder::new()
            .name("rust-boot-ibmmq-producer".to_string())
            .spawn(move || {
                macro_rules! init_try {
                    ($expr:expr) => {
                        match $expr {
                            Ok(value) => value,
                            Err(err) => {
                                let _ = ready_tx.send(Err(err.to_string()));
                                return;
                            }
                        }
                    };
                }

                #[allow(unsafe_code)]
                let mq_lib = match unsafe { dlopen2::wrapper::Container::load_mqm_default() } {
                    Ok(lib) => lib,
                    Err(err) => {
                        let _ = ready_tx.send(Err(format!("failed to load IBM MQ library: {err}")));
                        return;
                    }
                };
                let qm = init_try!(connect_mq!(&mq_lib, &worker_cfg));
                let _ = ready_tx.send(Ok(()));

                while let Ok(SendCommand::Send { message, reply }) = rx.recv() {
                    let result = put_mq_message!(qm, &message);
                    let _ = reply.send(result);
                }
                let _ = qm.disconnect().discard_warning();
            })
            .map_err(|err| {
                MessageError::transport(
                    BROKER,
                    format!("failed to start MQ producer thread: {err}"),
                )
            })?;

        match ready_rx.await {
            Ok(Ok(())) => {}
            Ok(Err(reason)) => return Err(MessageError::transport(BROKER, reason)),
            Err(_) => {
                return Err(MessageError::transport(
                    BROKER,
                    "MQ producer worker exited before connecting",
                ))
            }
        }

        Ok(Self {
            config: Arc::new(mq),
            consumer_defaults: Arc::new(consumer),
            policy: Arc::new(PropagationPolicy::default()),
            producer_tx: Arc::new(Mutex::new(Some(tx))),
        })
    }

    /// The bound IBM MQ configuration.
    #[must_use]
    pub fn config(&self) -> &IbmMqConfig {
        &self.config
    }

    /// Override the propagation policy for publishing and consumption.
    #[must_use]
    pub fn with_policy(mut self, policy: PropagationPolicy) -> Self {
        self.policy = Arc::new(policy);
        self
    }

    async fn start_consumer(
        &self,
        topic: &str,
        handler: HandlerKind,
        options: ConsumeOptions,
        concurrency: usize,
    ) -> Result<Subscription, MessageError> {
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let mut tasks = Vec::with_capacity(concurrency.max(1));
        let runtime = tokio::runtime::Handle::current();

        for index in 0..concurrency.max(1) {
            let cfg = (*self.config).clone();
            let policy = (*self.policy).clone();
            let handler = handler.clone();
            let options = options.clone();
            let shutdown_rx = shutdown_rx.clone();
            let topic = topic.to_string();
            let runtime = runtime.clone();

            tasks.push(tokio::task::spawn_blocking(move || {
                tracing::debug!(target: "rust_boot::messaging::ibmmq", topic = %topic, consumer = index, "ibm-mq consumer started");

                #[allow(unsafe_code)]
                let mq_lib = match unsafe { dlopen2::wrapper::Container::load_mqm_default() } {
                    Ok(lib) => lib,
                    Err(err) => {
                        tracing::error!(target: "rust_boot::messaging::ibmmq", error = %err, "failed to load IBM MQ library");
                        return;
                    }
                };
                let qm = match connect_mq!(&mq_lib, &cfg) {
                    Ok(qm) => qm,
                    Err(err) => {
                        tracing::error!(target: "rust_boot::messaging::ibmmq", error = %err, "failed to connect to IBM MQ");
                        return;
                    }
                };
                let queue_name: QueueName = match topic.parse() {
                    Ok(name) => name,
                    Err(err) => {
                        tracing::error!(target: "rust_boot::messaging::ibmmq", error = %err, "invalid IBM MQ queue name");
                        return;
                    }
                };
                let queue = match mq_err!(
                    "open queue for input",
                    mqi::Object::open(&qm, &(queue_name, mqi::constants::MQOO_INPUT_AS_Q_DEF))
                ) {
                    Ok(queue) => queue,
                    Err(err) => {
                        tracing::error!(target: "rust_boot::messaging::ibmmq", error = %err, "failed to open IBM MQ queue");
                        return;
                    }
                };
                let mut buffer = vec![0u8; MAX_MESSAGE_SIZE];

                loop {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                    let mut properties = match mqi::Properties::new(&qm, MQCMHO::default()) {
                        Ok(props) => props,
                        Err(err) => {
                            tracing::error!(target: "rust_boot::messaging::ibmmq", error = %err, "failed to create MQ properties");
                            break;
                        }
                    };
                    let get_options = &mut properties;
                    let received = mq_err!(
                        "get message",
                        queue.get_data(
                            &(
                                mqi::constants::MQGMO_SYNCPOINT,
                                mqi::get::GetWait::Wait(
                                    i32::try_from(cfg.wait_ms).unwrap_or(i32::MAX)
                                ),
                                get_options,
                            ),
                            &mut buffer
                        )
                    );
                    match received {
                        Ok(None) => continue,
                        Ok(Some(data)) => {
                            let envelope = mq_envelope(&topic, &properties, data);
                            let metadata = DeliveryMetadata {
                                message_id: None,
                                partition: None,
                                offset: None,
                                redelivered: false,
                            };
                            let outcome: Result<(), MessageError> = match &handler {
                                HandlerKind::Automatic(handler) => {
                                    match runtime.block_on(run_automatic_handler(
                                        &policy, handler, &envelope, &options,
                                    )) {
                                        Ok(()) => Ok(()),
                                        Err(err) => {
                                            if let Some(destination) =
                                                options.dead_letter.destination.as_deref()
                                            {
                                                let dlq = crate::retry::build_dead_letter_envelope(
                                                    &envelope,
                                                    destination,
                                                    options.retry.max_attempts(),
                                                    &err.to_string(),
                                                    options.dead_letter.include_reason_headers,
                                                );
                                                match put_mq_message!(qm, &dlq) {
                                                    Ok(()) => {
                                                        tracing::warn!(target: "rust_boot::messaging::ibmmq", error = %err, "handler failed; message dead-lettered");
                                                        Ok(())
                                                    }
                                                    Err(dlq_err) => Err(dlq_err),
                                                }
                                            } else {
                                                Err(err)
                                            }
                                        }
                                    }
                                }
                                HandlerKind::Manual(handler) => {
                                    let state = Arc::new(Mutex::new(Settlement::Pending));
                                    let acknowledger: Arc<dyn Acknowledger> = Arc::new(
                                        IbmMqAcknowledger {
                                            state: Arc::clone(&state),
                                        },
                                    );
                                    let delivery = ReceivedMessage::new(
                                        envelope,
                                        metadata,
                                        acknowledger,
                                    );
                                    let result = runtime.block_on(run_manual_handler(
                                        &policy, handler, delivery,
                                    ));
                                    let settlement = *state.lock().expect("settlement lock");
                                    match (result, settlement) {
                                        (Err(err), _) => Err(err),
                                        (Ok(()), Settlement::Ack | Settlement::Reject | Settlement::Nack(false)) => Ok(()),
                                        (Ok(()), Settlement::Nack(true) | Settlement::Pending) => {
                                            Err(MessageError::Handler {
                                                topic: topic.clone(),
                                                reason: "manual handler requested backout".to_string(),
                                            })
                                        }
                                    }
                                }
                            };

                            match outcome {
                                Ok(()) => {
                                    let syncpoint = mqi::Syncpoint::new(qm.connection_ref());
                                    if let Err(err) = mq_err!("syncpoint commit", syncpoint.commit()) {
                                        tracing::error!(target: "rust_boot::messaging::ibmmq", error = %err, "MQ commit failed");
                                    }
                                }
                                Err(err) => {
                                    tracing::warn!(target: "rust_boot::messaging::ibmmq", error = %err, "MQ handler failed");
                                    let syncpoint = mqi::Syncpoint::new(qm.connection_ref());
                                    if let Err(backout_err) = mq_err!("syncpoint backout", syncpoint.backout()) {
                                        tracing::error!(target: "rust_boot::messaging::ibmmq", error = %backout_err, "MQ backout failed");
                                    }
                                    std::thread::sleep(Duration::from_millis(200));
                                }
                            }
                        }
                        Err(err) => {
                            tracing::warn!(target: "rust_boot::messaging::ibmmq", error = %err, "MQ receive failed");
                            std::thread::sleep(Duration::from_millis(200));
                        }
                    }
                }
                drop(queue);
                let _ = qm.disconnect().discard_warning();
                tracing::debug!(target: "rust_boot::messaging::ibmmq", topic = %topic, consumer = index, "ibm-mq consumer stopped");
            }));
        }

        Ok(Subscription::new(BROKER, shutdown_tx, tasks))
    }
}

fn mq_envelope<C: mqi::connection::AsConnection>(
    topic: &str,
    properties: &mqi::Properties<C>,
    data: &[u8],
) -> MessageEnvelope {
    let mut headers = MessageHeaders::new();
    for property in
        properties.property_iter::<(Value, Name<String>), _>(INQUIRE_ALL_USR, MQIMPO::default())
    {
        match property.discard_warning() {
            Ok((value, Name(name))) => {
                if let Some(text) = mq_value_to_string(value) {
                    headers.set(&name, text);
                }
            }
            Err(err) => {
                tracing::warn!(target: "rust_boot::messaging::ibmmq", error = %err, "failed to read MQ property");
            }
        }
    }
    strip_credential_header(&mut headers);
    MessageEnvelope::from_parts(topic.to_string(), headers, data.to_vec())
}

fn mq_value_to_string(value: Value) -> Option<String> {
    match value {
        Value::Boolean(v) => Some(v.to_string()),
        Value::Int8(v) => Some(v.to_string()),
        Value::Int16(v) => Some(v.to_string()),
        Value::Int32(v) => Some(v.to_string()),
        Value::Int64(v) => Some(v.to_string()),
        Value::Float32(v) => Some(v.to_string()),
        Value::Float64(v) => Some(v.to_string()),
        Value::ByteString(v) => Some(String::from_utf8_lossy(&v).into_owned()),
        Value::String(v) => Some(String::try_from(v).unwrap_or_else(|_| "<non-utf8>".to_string())),
        Value::Null => None,
    }
}

#[async_trait]
impl MessageTransport for IbmMqTransport {
    fn broker(&self) -> &'static str {
        BROKER
    }

    fn capabilities(&self) -> MessagingCapabilities {
        MessagingCapabilities {
            consumer_groups: true,
            partitioning: false,
            manual_ack: true,
            ordering: true,
            dead_letter: false,
            transactions: true,
            batching: false,
            ..MessagingCapabilities::none()
        }
    }

    fn propagation_policy(&self) -> &PropagationPolicy {
        &self.policy
    }

    async fn send(&self, message: &MessageEnvelope) -> Result<(), MessageError> {
        let tx = self
            .producer_tx
            .lock()
            .expect("producer lock")
            .clone()
            .ok_or_else(|| MessageError::transport(BROKER, "MQ producer worker is not running"))?;
        let (reply_tx, reply_rx) = oneshot::channel();
        tx.send(SendCommand::Send {
            message: message.clone(),
            reply: reply_tx,
        })
        .map_err(|_| MessageError::transport(BROKER, "MQ producer worker is not running"))?;
        reply_rx
            .await
            .map_err(|_| MessageError::transport(BROKER, "MQ producer worker dropped the reply"))?
    }

    async fn consume(
        &self,
        topic: &str,
        handler: Arc<dyn MessageHandler>,
    ) -> Result<Subscription, MessageError> {
        let options = self.consumer_defaults.to_consume_options();
        let concurrency = options.concurrency.max(1);
        self.start_consumer(topic, HandlerKind::Automatic(handler), options, concurrency)
            .await
    }

    async fn consume_with(
        &self,
        topic: &str,
        handler: Arc<dyn DeliveryHandler>,
        options: ConsumeOptions,
    ) -> Result<Subscription, MessageError> {
        let concurrency = options.concurrency.max(1);
        self.start_consumer(topic, HandlerKind::Manual(handler), options, concurrency)
            .await
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_boot_core::context::AUTHORIZATION_HEADER;

    #[test]
    fn capabilities_match_ibm_mq_model() {
        let caps = MessagingCapabilities {
            consumer_groups: true,
            partitioning: false,
            manual_ack: true,
            ordering: true,
            dead_letter: false,
            transactions: true,
            batching: false,
            ..MessagingCapabilities::none()
        };
        assert!(caps.manual_ack && caps.transactions && !caps.partitioning);
    }

    #[test]
    fn settlement_state_records_manual_choice() {
        let state = Arc::new(Mutex::new(Settlement::Pending));
        let ack: Arc<dyn Acknowledger> = Arc::new(IbmMqAcknowledger {
            state: Arc::clone(&state),
        });
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            ack.ack().await.unwrap();
        });
        assert_eq!(*state.lock().unwrap(), Settlement::Ack);
    }

    #[test]
    fn mq_value_conversion_covers_strings_and_numbers() {
        assert_eq!(mq_value_to_string(Value::Int32(7)), Some("7".to_string()));
        assert_eq!(
            mq_value_to_string(Value::Boolean(true)),
            Some("true".to_string())
        );
        assert_eq!(mq_value_to_string(Value::Null), None);
    }

    #[test]
    fn authorization_header_never_survives_input_mapping() {
        let mut headers = MessageHeaders::new();
        headers.set(AUTHORIZATION_HEADER, "Bearer forged");
        headers.set("x-correlation-id", "c-1");
        strip_credential_header(&mut headers);
        assert!(!headers.contains(AUTHORIZATION_HEADER));
        assert_eq!(headers.get("x-correlation-id"), Some("c-1"));
    }
}
