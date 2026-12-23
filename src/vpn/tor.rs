//! No global Tor singleton or system proxy. Only tabs and their bridges own a
//! sender. Dropping the last one cancels bootstrap and all circuit tasks.
use arti_client::{
    DataStream, IsolationToken, StreamPrefs, TorClient, config::TorClientConfigBuilder,
};
use std::{
    io::{self, ErrorKind},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    time::Duration,
};
use tokio::sync::{mpsc, oneshot};

pub(crate) const CHECK: &str = "https://check.torproject.org/api/ip";
const LIMIT: usize = 96;
pub(crate) const BOOT: Duration = Duration::from_secs(90);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(crate) enum Status {
    Preparing = 1,
    Ready = 2,
    Failed = 3,
}

struct Request {
    host: String,
    isolation: IsolationToken,
    reply: oneshot::Sender<io::Result<DataStream>>,
}

struct Inner {
    jobs: mpsc::Sender<Request>,
    status: Arc<AtomicU8>,
    _stop: oneshot::Sender<()>,
}

#[derive(Clone)]
pub(crate) struct Session(Arc<Inner>);

// Poll cancellation first, including when both futures are ready.
pub(crate) async fn cancel_on<F: Future>(work: F, stop: impl Future) -> Option<F::Output> {
    let mut work = std::pin::pin!(work);
    let mut stop = std::pin::pin!(stop);
    std::future::poll_fn(|cx| {
        if stop.as_mut().poll(cx).is_ready() {
            std::task::Poll::Ready(None)
        } else {
            work.as_mut().poll(cx).map(Some)
        }
    })
    .await
}

impl Session {
    #[cfg(feature = "dev-mcp")]
    pub(crate) fn shutdown_signal(&self) -> std::sync::Weak<AtomicU8> {
        Arc::downgrade(&self.0.status)
    }

    #[cfg(test)]
    pub(crate) fn closed() -> Self {
        Self(Arc::new(Inner {
            jobs: mpsc::channel(1).0,
            status: Arc::new(AtomicU8::new(1)),
            _stop: oneshot::channel().0,
        }))
    }

    pub(crate) fn status(&self) -> Status {
        if self.0.jobs.is_closed() {
            return Status::Failed;
        }
        match self.0.status.load(Ordering::Acquire) {
            1 => Status::Preparing,
            2 => Status::Ready,
            _ => Status::Failed,
        }
    }

    pub(crate) fn start(dir: PathBuf) -> crate::Result<Self> {
        let events = crate::native::proxy()?;
        let (jobs, mut requests) = mpsc::channel::<Request>(LIMIT);
        let (stop, stopped) = oneshot::channel::<()>();
        let status = Arc::new(AtomicU8::new(Status::Preparing as u8));
        let state = status.clone();
        std::thread::Builder::new()
            .name("vectra-tor".into())
            .stack_size(4 << 20)
            .spawn(move || {
                let notify = |value: Status| {
                    state.store(value as u8, Ordering::Release);
                    let _ = events.send_event(crate::Msg::TorState);
                };
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .max_blocking_threads(4)
                    .thread_keep_alive(Duration::from_secs(5))
                    .build()
                else {
                    notify(Status::Failed);
                    return;
                };
                let run = async {
                    let config = TorClientConfigBuilder::from_directories(
                        dir.join("state"),
                        dir.join("cache"),
                    )
                    .build()
                    .map_err(|_| ())?;
                    let client = tokio::time::timeout(BOOT, TorClient::create_bootstrapped(config))
                        .await
                        .map_err(|_| ())?
                        .map_err(|_e| {
                            #[cfg(feature = "dev-mcp")]
                            eprintln!(
                                "Inicialização da rede Tor: {:?}",
                                arti_client::HasKind::kind(&_e)
                            );
                        })?;
                    notify(Status::Ready);
                    let mut active = tokio::task::JoinSet::new();
                    while let Some(request) = requests.recv().await {
                        while active.try_join_next().is_some() {}
                        if request.reply.is_closed() || active.len() >= LIMIT {
                            continue;
                        }
                        let client = client.clone();
                        active.spawn(async move {
                            let mut prefs = StreamPrefs::new();
                            prefs.set_isolation(request.isolation);
                            let mut reply = request.reply;
                            let open =
                                client.connect_with_prefs((request.host.as_str(), 443), &prefs);
                            if let Some(result) = cancel_on(open, reply.closed()).await {
                                let _ = reply.send(
                                    result.map_err(|_| io::Error::from(ErrorKind::NotConnected)),
                                );
                            }
                        });
                    }
                    Ok::<_, ()>(())
                };
                if let Some(Err(())) = runtime.block_on(cancel_on(run, stopped)) {
                    notify(Status::Failed);
                }
                runtime.shutdown_background();
            })?;
        Ok(Self(Arc::new(Inner {
            jobs,
            status,
            _stop: stop,
        })))
    }

    // Each private WebView gets a different circuit isolation token, even
    // when it inherits the same directory manager from a parent tab.
    pub(crate) async fn connect(
        &self,
        host: String,
        port: u16,
        isolation: IsolationToken,
    ) -> io::Result<DataStream> {
        if !allowed(&host, port) {
            return Err(ErrorKind::PermissionDenied.into());
        }
        let (reply, stream) = oneshot::channel();
        self.0
            .jobs
            .try_send(Request {
                host,
                isolation,
                reply,
            })
            .map_err(|_| ErrorKind::NotConnected)?;
        stream.await.map_err(|_| ErrorKind::NotConnected)?
    }
}

fn allowed(host: &str, port: u16) -> bool {
    port == 443
        && crate::dns::valid_host(host)
        && !crate::google::blocked_host(host)
        && host.parse::<std::net::IpAddr>().is_err()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn discarded_requests_cancel_before_connecting() {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(async {
                let (mut tx, rx) = oneshot::channel::<()>();
                assert_eq!(cancel_on(async { 42 }, tx.closed()).await, Some(42));
                drop(rx);
                assert_eq!(
                    cancel_on(async { panic!("orphan request") }, tx.closed()).await,
                    None::<()>
                );
            });
    }
    #[test]
    fn only_public_tls_destinations() {
        assert!(allowed("example.org", 443));
        assert!(!allowed("example.org", 80));
        for host in [
            "localhost",
            "127.0.0.1",
            "192.168.1.2",
            "::1",
            "intranet",
            "169.254.169.254",
        ] {
            assert!(!allowed(host, 443), "{host}");
        }
    }
}
